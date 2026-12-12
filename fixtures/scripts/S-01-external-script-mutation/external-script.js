// Task 1.9b fixture: the external script mutates the DOM during the boot
// pass, which proves the discover -> deliver -> attach order end to end.
var payload = document.getElementById('payload');
payload.setAttribute('data-executed', 'yes');
document.appendChild(document.querySelector('body'), payload);
