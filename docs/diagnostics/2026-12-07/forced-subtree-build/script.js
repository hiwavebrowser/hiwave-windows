// The writes and reads both tests run. ROOT is document (light) or the host's shadow root (shadow).
var box = ROOT.getElementById('box'); var w = [];
var p = document.createElement('p'); p.className = 'a'; box.appendChild(p);
w.push(box.offsetHeight);
var q = document.createElement('p'); box.appendChild(q);
w.push(q.offsetTop, box.offsetHeight);
w.push(document.getElementById('last').offsetTop);
window.__w = w.join();
