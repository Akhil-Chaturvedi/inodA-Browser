// Task 1.9b fixture: the dynamically inserted script mutates the DOM once
// the pump issues its request and the shell delivers the response.
var payload = document.getElementById('payload');
payload.setAttribute('data-executed', 'yes');
document.appendChild(document.querySelector('body'), payload);
