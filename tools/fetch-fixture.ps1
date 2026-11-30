# tools/fetch-fixture.ps1 - offline fixture acquisition (the `wget -p -k` fallback).
#
# The canonical acquisition method is the SingleFile browser extension (one
# self-contained HTML file, subresources inlined as data URIs). Where a
# browser-capture is not available, this script produces a directory fixture
# instead: index.html plus an assets/ folder, with references rewritten to
# relative paths so the page loads offline.
#
# Usage:
#   powershell -File tools\fetch-fixture.ps1 -Url <url> -Cohort a -Name A-1-wikipedia-mobile
#
# Output:
#   fixtures/<cohort>/<name>/index.html
#   fixtures/<cohort>/<name>/assets/<sanitized-name>
#   fixtures/<cohort>/<name>/provenance.json
#
# Notes:
# - Subresource fetching is one level deep: page -> CSS/JS/images, plus
#   url(...) / @import references inside captured CSS. Nested CSS is followed
#   one more level. Lazy-loaded images (srcset candidates, loading=lazy) are
#   captured from the initial HTML only; the corpus is a saved snapshot, not a
#   live crawl (see docs/fixtures.md for the refresh rule).
# - Query strings are folded into a content-hashed filename to keep paths flat
#   and collision-free (MediaWiki load.php?... URLs).
# - Scripts are captured only as plain <script src> references. Bundlers that
#   build DOM at runtime will not be reproduced by this snapshot; fixtures that
#   need faithful JS behavior should be captured with SingleFile instead and
#   noted in provenance.json ("method": "singlefile").
param(
    [Parameter(Mandatory = $true)][string]$Url,
    [Parameter(Mandatory = $true)][string]$Name,
    [ValidateSet("a", "b", "c", "malformed")][string]$Cohort = "a"
)

$ErrorActionPreference = "Stop"

$UA = "Mozilla/5.0 (Linux; armv7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/77.0.3865.120 Mobile Safari/537.36"
$OutDir = Join-Path (Join-Path (Join-Path $PSScriptRoot "..") "fixtures") "$Cohort\$Name"
$AssetsDir = Join-Path $OutDir "assets"

# Acquisition is bounded: untrusted pages must not be able to turn a capture
# into arbitrary local/internal fetching or an unbounded disk/memory read.
$MaxResourceBytes = 25MB
$MaxTotalBytes = 100MB
$script:TotalBytesFetched = 0
$script:AssetMap = @{}
$script:CssQueued = @{}

if (Test-Path $OutDir) {
    Write-Error "Output directory already exists: $OutDir (delete it or pick another name)"
}

New-Item -ItemType Directory -Path $AssetsDir -Force | Out-Null

function Test-PublicHttpUrl([string]$candidate) {
    if ([string]::IsNullOrWhiteSpace($candidate)) { return $false }
    try {
        $uri = [System.Uri]$candidate
    } catch { return $false }
    if ($uri.Scheme -ne "http" -and $uri.Scheme -ne "https") { return $false }
    if (-not [string]::IsNullOrEmpty($uri.UserInfo)) { return $false }
    if ($uri.IsLoopback -or $uri.IsFile -or $uri.IsUnc) { return $false }
    # A public capture has no reason to target a single-label intranet name.
    if ($uri.IdnHost -notmatch '\.') { return $false }
    try {
        $addresses = [System.Net.Dns]::GetHostAddresses($uri.IdnHost)
    } catch { return $false }
    foreach ($address in $addresses) {
        if ($address.IsLoopback) { return $false }
        $bytes = $address.GetAddressBytes()
        if ($address.AddressFamily -eq [System.Net.Sockets.AddressFamily]::InterNetwork) {
            if ($bytes[0] -eq 10) { return $false }
            if ($bytes[0] -eq 127) { return $false }
            if ($bytes[0] -eq 169 -and $bytes[1] -eq 254) { return $false }
            if ($bytes[0] -eq 172 -and $bytes[1] -ge 16 -and $bytes[1] -le 31) { return $false }
            if ($bytes[0] -eq 192 -and $bytes[1] -eq 168) { return $false }
        }
        elseif ($address.AddressFamily -eq [System.Net.Sockets.AddressFamily]::InterNetworkV6) {
            if ($address.IsLinkLocal) { return $false }
            if ($address.IsSiteLocal) { return $false }
            if ($bytes[0] -ge 0xfc -and $bytes[0] -le 0xfd) { return $false }
        }
    }
    return $true
}

function Get-UrlToMemory([string]$u) {
    if (-not (Test-PublicHttpUrl $u)) {
        Write-Warning "REFUSED non-public HTTP(S) URL: $u"
        return $null
    }
    # 3 attempts: transient connection resets are common on mobile-grade networks
    # and would otherwise abort an entire capture.
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        $tmp = New-TemporaryFile
        # Keep curl stderr out of PowerShell's native-error path: under
        # ErrorActionPreference=Stop it would bypass the retry/exit-code logic.
        # -f makes HTTP error statuses failures; protocol switches and DNS checks
        # keep redirects on public HTTP(S) destinations.
        $effectiveUrl = & curl.exe -sSfL -A $UA --compressed --max-time 30 --max-filesize $MaxResourceBytes --proto '=http,https' --proto-redir '=http,https' -o $tmp.FullName -w "%{url_effective}" $u 2>$null
        $code = $LASTEXITCODE
        if ($code -eq 0) {
            $effectiveUrl = ([string]$effectiveUrl).Trim()
            if (-not (Test-PublicHttpUrl $effectiveUrl)) {
                Write-Warning "REFUSED redirect to non-public HTTP(S) URL: $effectiveUrl"
                Remove-Item $tmp.FullName -ErrorAction SilentlyContinue
                return $null
            }
            $file = Get-Item -LiteralPath $tmp.FullName
            if ($file.Length -gt $MaxResourceBytes) {
                Write-Warning "REFUSED oversized resource ($($file.Length) bytes): $u"
                Remove-Item $tmp.FullName -ErrorAction SilentlyContinue
                return $null
            }
            if ($script:TotalBytesFetched + $file.Length -gt $MaxTotalBytes) {
                Write-Warning "REFUSED resource after aggregate byte limit: $u"
                Remove-Item $tmp.FullName -ErrorAction SilentlyContinue
                return $null
            }
            $bytes = [System.IO.File]::ReadAllBytes($tmp.FullName)
            $script:TotalBytesFetched += $bytes.Length
            Remove-Item $tmp.FullName -ErrorAction SilentlyContinue
            return $bytes
        }
        Remove-Item $tmp.FullName -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds (300 * $attempt)
    }
    return $null
}

function Get-SanitizedAssetName([string]$u, [string]$ext) {
    # Flat, collision-free name: sanitized basename + short content-independent
    # hash of the full URL (query strings make basenames collide).
    $base = ([uri]$u).AbsolutePath.Split("/")[-1]
    if ([string]::IsNullOrWhiteSpace($base)) { $base = "index" }
    $base = ($base -replace '[^A-Za-z0-9._-]', '_')
    if ($base.Length -gt 60) { $base = $base.Substring(0, 60) }
    $hash = ([System.Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes($u)))
    $short = (($hash[0..5] | ForEach-Object { $_.ToString("x2") }) -join "")
    $hasExt = $base -match '\.[A-Za-z0-9]{2,5}$'
    if (-not $hasExt -and $ext) { $base = "$base.$ext" }
    return "${base}.${short}"
}

$provenanceFiles = New-Object System.Collections.Generic.List[object]
$cssQueue = New-Object System.Collections.Generic.List[object]  # {url, localPath}

function Update-ProvenanceHash([string]$relativePath, [byte[]]$bytes) {
    $sha = [System.Security.Cryptography.SHA256]::Create().ComputeHash($bytes)
    $shaHex = (($sha | ForEach-Object { $_.ToString("x2") }) -join "")
    foreach ($entry in $script:provenanceFiles) {
        if ($entry.file -eq $relativePath) {
            $entry.sha256 = $shaHex
            return
        }
    }
}

function Save-Subresource([string]$u, [string]$ext) {
    # Returns the relative reference to use inside HTML/CSS, or $null on failure.
    if (-not $u -or $u.StartsWith("data:")) { return $null }
    $u = $u.Trim()
    # One canonical acquisition decision per URL. Repeated references reuse the
    # same local asset and are still rewritten by every caller.
    if ($script:AssetMap.ContainsKey($u)) { return $script:AssetMap[$u] }
    $bytes = Get-UrlToMemory $u
    if (-not $bytes -or $bytes.Length -eq 0) {
        Write-Warning "FAILED to fetch: $u"
        $script:AssetMap[$u] = $null
        return $null
    }
    $assetName = Get-SanitizedAssetName $u $ext
    $assetPath = Join-Path $AssetsDir $assetName
    [System.IO.File]::WriteAllBytes($assetPath, $bytes)
    $sha = [System.Security.Cryptography.SHA256]::Create().ComputeHash($bytes)
    $shaHex = (($sha | ForEach-Object { $_.ToString("x2") }) -join "")
    $relativePath = "assets/$assetName"
    $script:provenanceFiles.Add(@{ url = $u; file = $relativePath; sha256 = $shaHex })
    $script:AssetMap[$u] = $relativePath
    if ($ext -eq "css" -and -not $script:CssQueued.ContainsKey($u)) {
        $script:CssQueued[$u] = $true
        $script:cssQueue.Add(@{ url = $u; localPath = $assetPath })
    }
    return $relativePath
}

# --- 1. Fetch the page ---
Write-Host "Fetching page: $Url"
$pageBytes = Get-UrlToMemory $Url
if (-not $pageBytes) { Write-Error "Could not fetch $Url" }
[System.IO.File]::WriteAllBytes((Join-Path $OutDir "index.html"), $pageBytes)
$html = [Text.Encoding]::UTF8.GetString($pageBytes)

# Decode HTML entities that survived attribute extraction (&amp; in particular:
# MediaWiki load.php URLs would otherwise request a literal "&amp;" parameter).
function ConvertFrom-HtmlEntity([string]$s) {
    return $s.Replace("&amp;", "&").Replace("&lt;", "<").Replace("&gt;", ">").Replace("&quot;", '"').Replace("&#39;", "'")
}

# Resolve a possibly-relative reference against the page URL.
function Resolve-Ref([string]$ref, [string]$baseUrl) {
    if (-not $ref) { return $null }
    $ref = (ConvertFrom-HtmlEntity $ref).Trim()
    if ($ref.StartsWith("data:") -or $ref.StartsWith("#") -or $ref -match '^(javascript|mailto|tel):') { return $null }
    try {
        $b = [uri]$baseUrl
        $r = [System.Uri]::new($b, $ref)
        return $r.AbsoluteUri
    } catch { return $null }
}

# --- 2. Extract + fetch stylesheet links ---
$linkMatches = [regex]::Matches($html, '<link\b[^>]*>')
foreach ($m in $linkMatches) {
    $tag = $m.Value
    if ($tag -notmatch 'rel\s*=\s*["'']?stylesheet') { continue }
    $href = [regex]::Match($tag, 'href\s*=\s*["'']([^"'']+)["'']').Groups[1].Value
    $abs = Resolve-Ref $href $Url
    if ($abs) {
        $local = Save-Subresource $abs "css"
        if ($local) {
            $html = $html.Replace($tag, $tag.Replace($href, $local))
        }
    }
}

# --- 3. Extract + fetch scripts (plain src only) ---
$scriptMatches = [regex]::Matches($html, '<script\b[^>]*\bsrc\s*=\s*["'']([^"'']+)["''][^>]*>')
foreach ($m in $scriptMatches) {
    $src = $m.Groups[1].Value
    $abs = Resolve-Ref $src $Url
    if ($abs) {
        $local = Save-Subresource $abs "js"
        if ($local) {
            $tag = $m.Value
            $html = $html.Replace($tag, $tag.Replace($src, $local))
        }
    }
}

# --- 4. Images: src, plus the first candidate of each srcset entry ---
$imgSrcMatches = [regex]::Matches($html, '(<img\b[^>]*\b(?:src|srcset)\s*=\s*["''])([^"'']+)(")') 
foreach ($m in $imgSrcMatches) {
    $raw = $m.Groups[2].Value
    $candidates = @()
    if ($raw -match ',') {
        # srcset: "url 1x, url2 2x, ..." - take every candidate URL
        foreach ($part in $raw -split ',') {
            $cand = ($part.Trim() -split '\s+')[0]
            if ($cand) { $candidates += $cand }
        }
    } else {
        $candidates += $raw
    }
    $newRaw = $raw
    foreach ($cand in $candidates) {
        $abs = Resolve-Ref $cand $Url
        if (-not $abs) { continue }
        $ext = "img"
        if ($abs -match '\.(png|jpe?g|gif|webp|svg|avif)') { $ext = $Matches[1] -replace 'jpeg', 'jpg' }
        $local = Save-Subresource $abs $ext
        if ($local) { $newRaw = $newRaw.Replace($cand, $local) }
    }
    if ($newRaw -ne $raw) { $html = $html.Replace($raw, $newRaw) }
}

# --- 5. Follow CSS: rewrite url(...)/@import inside captured CSS, one extra level ---
$level = 0
while ($script:cssQueue.Count -gt 0 -and $level -lt 2) {
    $level++
    $batch = $script:cssQueue.ToArray()
    $script:cssQueue.Clear()
    foreach ($item in $batch) {
        $cssText = [System.IO.File]::ReadAllText($item.localPath)
        $refMatches = [regex]::Matches($cssText, 'url\(\s*[''"]?([^''")]+)[''"]?\s*\)|@import\s+(?:url\(\s*[''"]?([^''")]+)[''"]?\s*\)|[''"]([^''"]+)[''"])')
        foreach ($m in $refMatches) {
            $ref = $m.Groups[1].Value; if (-not $ref) { $ref = $m.Groups[2].Value }
            if (-not $ref) { $ref = $m.Groups[3].Value }
            $abs = Resolve-Ref $ref $item.url
            if (-not $abs) { continue }
            $ext = "css"
            if ($abs -match '\.(png|jpe?g|gif|webp|svg|avif|woff2?|ttf|otf)') { $ext = $Matches[1] -replace 'jpeg', 'jpg' }
            $local = Save-Subresource $abs $ext
            if ($local) { $cssText = $cssText.Replace($ref, "../$local") }
        }
        [System.IO.File]::WriteAllText($item.localPath, $cssText)
        # The asset was rewritten after acquisition; provenance must describe
        # the exact fixture bytes, not the original network response.
        $relativePath = $script:AssetMap[$item.url]
        Update-ProvenanceHash $relativePath ([System.IO.File]::ReadAllBytes($item.localPath))
    }
}

# --- 6. Write rewritten HTML + provenance ---
[System.IO.File]::WriteAllText((Join-Path $OutDir "index.html"), $html, (New-Object System.Text.UTF8Encoding($false)))
$finalIndexBytes = [System.IO.File]::ReadAllBytes((Join-Path $OutDir "index.html"))
$sha = [System.Security.Cryptography.SHA256]::Create().ComputeHash($finalIndexBytes)
$pageSha = (($sha | ForEach-Object { $_.ToString("x2") }) -join "")

$provenance = [ordered]@{
    url          = $Url
    captured     = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    method       = "fetch-fixture.ps1 (wget -p -k equivalent)"
    cohort       = $Cohort
    index_sha256 = $pageSha
    files        = $provenanceFiles
} | ConvertTo-Json -Depth 4
[System.IO.File]::WriteAllText((Join-Path $OutDir "provenance.json"), $provenance, (New-Object System.Text.UTF8Encoding($false)))

Write-Host ""
Write-Host "Fixture written to $OutDir"
Write-Host "  subresources: $($provenanceFiles.Count)"
Write-Host "  index.html sha256: $($pageSha.Substring(0,16))..."
