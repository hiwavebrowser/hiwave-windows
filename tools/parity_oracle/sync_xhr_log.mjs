// What a browser does with a synchronous XMLHttpRequest on the window
// (open(method, url, false)): the events and readyState seen during send(),
// what send() returns and throws, the response fields afterwards, the
// responseType / timeout restrictions, and that no other task (a timer) runs
// while send() blocks. The cases of the engine's sync-XHR tests (SYNC-XHR;
// JetStream's multi-inspector-code-load loads its code this way).
//
// Everything is served from a loopback server this script starts; each page
// posts its own report back to it (with an ASYNC request), so the same pages
// measure the oracle's Chrome and RustKit.
//
// usage:
//   node tools/parity_oracle/sync_xhr_log.mjs            # Chrome (headless)
//   node tools/parity_oracle/sync_xhr_log.mjs --rustkit <parity-capture binary>
//   node tools/parity_oracle/sync_xhr_log.mjs --only basic,json_before_open
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> selects the oracle binary.
import http from 'http';
import { execFile } from 'child_process';

const argv = process.argv.slice(2);
const flag = (name) => { const i = argv.indexOf(name); return i < 0 ? null : argv[i + 1]; };
const rustkit = flag('--rustkit');
const only = flag('--only') ? flag('--only').split(',') : null;

// L collects lines; R(x) records an exception's name and message shape; done()
// posts the report asynchronously.
const HARNESS = `<script>
var L=[];function log(s){L.push(String(s));}
function R(f){try{var v=f();return 'ok:'+v;}catch(e){return 'throw:'+(e&&e.name)+':'+(e instanceof DOMException?'DOMException':(e&&e.constructor&&e.constructor.name));}}
function watch(x){['readystatechange','loadstart','progress','load','loadend','error','abort','timeout'].forEach(function(t){x.addEventListener(t,function(e){log('ev '+t+' rs='+x.readyState+(e.lengthComputable!==undefined?' lc='+e.lengthComputable+' loaded='+e.loaded+' total='+e.total:''));});});
 ['loadstart','progress','load','loadend'].forEach(function(t){x.upload.addEventListener(t,function(){log('upload '+t);});});}
function done(){var x=new XMLHttpRequest();x.open('POST','/report?case='+CASE);x.send(L.join(' | '));}
</script>`;

const CASES = {
  // The plain case: readyState after open, events during send, fields after.
  basic: `<script>
    var x=new XMLHttpRequest();watch(x);
    log('open '+R(function(){x.open('GET','/text',false);}));log('rs after open='+x.readyState);
    log('send '+R(function(){return x.send();}));
    log('rs='+x.readyState+' status='+x.status+' statusText='+x.statusText+' type='+JSON.stringify(x.responseType));
    log('text='+JSON.stringify(x.responseText)+' response='+JSON.stringify(x.response));
    log('ctype='+x.getResponseHeader('content-type')+' url='+x.responseURL.replace(location.origin,''));
    done();</script>`,
  // A data URL is not where JetStream goes, but the script tag case is: load code, eval it.
  load_and_eval: `<script>
    var x=new XMLHttpRequest();x.open('GET','/code.js',false);x.send();
    log('status='+x.status);log('eval '+R(function(){return (0,eval)(x.responseText);}));log('fromCode='+(typeof fromCode==='function'?fromCode():'missing'));
    done();</script>`,
  // responseType set before open(sync): open throws; set after open(sync): the setter throws.
  json_before_open: `<script>
    var x=new XMLHttpRequest();x.responseType='json';
    log('open '+R(function(){x.open('GET','/text',false);}));log('rs='+x.readyState+' type='+x.responseType);
    done();</script>`,
  json_after_open: `<script>
    var x=new XMLHttpRequest();x.open('GET','/text',false);
    log('set '+R(function(){x.responseType='json';}));log('type='+JSON.stringify(x.responseType));
    log('set text '+R(function(){x.responseType='text';}));log('type='+JSON.stringify(x.responseType));
    log('send '+R(function(){x.send();}));log('status='+x.status+' text='+JSON.stringify(x.responseText));
    done();</script>`,
  arraybuffer_after_open: `<script>
    var x=new XMLHttpRequest();x.open('GET','/text',false);
    log('set '+R(function(){x.responseType='arraybuffer';}));log('type='+JSON.stringify(x.responseType));
    done();</script>`,
  // timeout: set before open(sync) then open; open(sync) then set timeout.
  timeout_before_open: `<script>
    var x=new XMLHttpRequest();x.timeout=500;
    log('open '+R(function(){x.open('GET','/text',false);}));log('rs='+x.readyState+' timeout='+x.timeout);
    log('send '+R(function(){x.send();}));log('status='+x.status);
    done();</script>`,
  timeout_after_open: `<script>
    var x=new XMLHttpRequest();x.open('GET','/text',false);
    log('set '+R(function(){x.timeout=500;}));log('timeout='+x.timeout);
    done();</script>`,
  // HTTP error status: no throw, the body is there.
  status_404: `<script>
    var x=new XMLHttpRequest();watch(x);x.open('GET','/missing',false);
    log('send '+R(function(){x.send();}));log('rs='+x.readyState+' status='+x.status+' text='+JSON.stringify(x.responseText));
    done();</script>`,
  // A network error: send throws NetworkError; the events fired; the fields after.
  network_error: `<script>
    var x=new XMLHttpRequest();watch(x);x.open('GET','/hangup',false);
    log('send '+R(function(){x.send();}));log('rs='+x.readyState+' status='+x.status+' text='+JSON.stringify(x.responseText));
    done();</script>`,
  // A redirect is followed; responseURL is the final URL.
  redirect: `<script>
    var x=new XMLHttpRequest();x.open('GET','/redirect',false);x.send();
    log('status='+x.status+' url='+x.responseURL.replace(location.origin,'')+' text='+JSON.stringify(x.responseText));
    done();</script>`,
  // POST with a body; upload listeners registered.
  post_echo: `<script>
    var x=new XMLHttpRequest();watch(x);x.open('POST','/echo',false);x.setRequestHeader('content-type','text/plain');
    log('send '+R(function(){x.send('hello sync');}));log('status='+x.status+' text='+JSON.stringify(x.responseText));
    done();</script>`,
  // A slow response blocks the script: elapsed time, and a 0 ms timer set before send does not run during it.
  blocks: `<script>
    var fired=false;setTimeout(function(){fired=true;log('timer ran');},0);
    var t0=Date.now();var x=new XMLHttpRequest();x.open('GET','/slow',false);x.send();var dt=Date.now()-t0;
    log('blocked>=400ms='+(dt>=400)+' timer fired during send='+fired+' status='+x.status);
    setTimeout(function(){log('after: fired='+fired);done();},50);</script>`,
  // open(sync) twice and abort() after a finished sync request.
  reuse_and_abort: `<script>
    var x=new XMLHttpRequest();x.open('GET','/text',false);x.send();var a=x.responseText;
    x.open('GET','/code.js',false);log('rs after reopen='+x.readyState+' text='+JSON.stringify(x.responseText));x.send();
    log('first='+JSON.stringify(a)+' second has fromCode='+(x.responseText.indexOf('fromCode')>=0));
    log('abort '+R(function(){x.abort();}));log('rs after abort='+x.readyState+' status='+x.status);
    done();</script>`,
  // Control for abort() after a finished request, asynchronous: whether status resets there too.
  async_abort_after_done: `<script>
    var x=new XMLHttpRequest();x.open('GET','/text');x.onloadend=function(){
      log('done rs='+x.readyState+' status='+x.status);
      log('abort '+R(function(){x.abort();}));log('rs after abort='+x.readyState+' status='+x.status+' text='+JSON.stringify(x.responseText)+' headers='+JSON.stringify(x.getAllResponseHeaders()));
      done();};x.send();</script>`,
};

const reports = {};
const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1');
  if (url.pathname === '/report') {
    let body = '';
    req.on('data', (d) => { body += d; });
    req.on('end', () => { reports[url.searchParams.get('case')] = body; res.writeHead(204).end(); });
    return;
  }
  if (url.pathname.startsWith('/case/')) {
    const name = url.pathname.slice(6);
    res.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' });
    res.end(`<!doctype html><html><head><script>var CASE='${name}';</script>${HARNESS}</head><body>${CASES[name]}</body></html>`);
  } else if (url.pathname === '/text') {
    res.writeHead(200, { 'content-type': 'text/plain', 'cache-control': 'no-store' }).end('sync body');
  } else if (url.pathname === '/code.js') {
    res.writeHead(200, { 'content-type': 'text/javascript', 'cache-control': 'no-store' }).end('function fromCode(){return "code ran";}');
  } else if (url.pathname === '/redirect') {
    res.writeHead(302, { location: '/text', 'cache-control': 'no-store' }).end();
  } else if (url.pathname === '/echo') {
    let body = '';
    req.on('data', (d) => { body += d; });
    req.on('end', () => res.writeHead(200, { 'content-type': 'text/plain', 'cache-control': 'no-store' }).end('got:' + body));
  } else if (url.pathname === '/slow') {
    setTimeout(() => res.writeHead(200, { 'content-type': 'text/plain', 'cache-control': 'no-store' }).end('slow'), 500);
  } else if (url.pathname === '/hangup') {
    req.socket.destroy();
  } else {
    res.writeHead(404, { 'content-type': 'text/plain', 'cache-control': 'no-store' }).end('not found');
  }
});
await new Promise((ok) => server.listen(0, '127.0.0.1', ok));
const origin = `http://127.0.0.1:${server.address().port}`;
const names = Object.keys(CASES).filter((n) => !only || only.includes(n));
const reported = (name, ms) => new Promise((ok) => {
  const started = Date.now();
  const poll = setInterval(() => {
    if (reports[name] !== undefined || Date.now() - started > ms) { clearInterval(poll); ok(); }
  }, 50);
});

const consoleLines = {};
if (rustkit) {
  console.log('rustkit ' + rustkit);
  const queue = names.slice();
  const lane = async () => {
    for (let name = queue.shift(); name; name = queue.shift()) {
      await new Promise((ok) => execFile(rustkit,
        ['--url', `${origin}/case/${name}`, '--width', '800', '--height', '600', '--live-ms', '3000', '--post-load-live'],
        { timeout: 60000 }, () => ok()));
    }
  };
  await Promise.all([lane(), lane(), lane(), lane()]);
} else {
  const { chromium } = await import('playwright');
  const browser = await chromium.launch({ headless: true, executablePath: process.env.PARITY_CHROME_PATH || undefined });
  console.log('chrome ' + browser.version());
  for (const name of names) {
    const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
    consoleLines[name] = [];
    page.on('console', (m) => { if (m.type() === 'warning' || m.type() === 'error') consoleLines[name].push(m.type() + ': ' + m.text().replace(origin, '')); });
    await page.goto(`${origin}/case/${name}`, { waitUntil: 'commit' });
    await reported(name, 12000);
    await page.close();
  }
  await browser.close();
}
for (const name of names) {
  console.log(`\n## ${name}\n${(reports[name] ?? '(no report)').split(' | ').join('\n')}`);
  for (const line of consoleLines[name] || []) console.log('console ' + line.slice(0, 200));
}
server.close();
