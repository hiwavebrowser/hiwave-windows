#!/usr/bin/env python3
"""Where Chrome goes for a form submission or a link click (NAV-FORMS).

Each case is a page served from http://127.0.0.1:<port>/case/<n>. Its script submits
a form or clicks a link once loaded; the server answers every other request (and the
case's own URL with a query) with a page whose body is the method for a POST, the
path and the query, and Chrome's --dump-dom prints it. `stayed`: no navigation.

Usage: form_navigation_cases.py <chrome> <cases.json> [--write]
The cases file lists {name, html, chrome}; --write records Chrome's answer, otherwise
a difference from the recorded one exits 1.
"""
import html, json, subprocess, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PAGES = {}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        path = self.path
        if path.startswith('/case/') and '?' not in path:
            body = PAGES.get(path[len('/case/'):], '')
        else:
            body = '<!doctype html><pre id=landed>%s</pre>' % html.escape(path)
        data = body.encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        n = int(self.headers.get('Content-Length') or 0)
        self.rfile.read(n)
        data = ('<!doctype html><pre id=landed>POST %s</pre>' % html.escape(self.path)).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def landed(chrome, url):
    try:
        out = subprocess.run(
            [chrome, '--headless=new', '--disable-gpu', '--no-first-run', '--virtual-time-budget=3000',
             '--dump-dom', url],
            capture_output=True, text=True, timeout=60, encoding="utf-8").stdout
    except subprocess.TimeoutExpired:
        return 'timeout'
    i = out.find('<pre id="landed">')
    if i < 0:
        return 'stayed'
    return html.unescape(out[i + len('<pre id="landed">'):out.find('</pre>', i)])


def main():
    chrome, path = sys.argv[1], sys.argv[2]
    write = '--write' in sys.argv
    cases = json.load(open(path, encoding="utf-8"))
    srv = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    port = srv.server_address[1]
    bad = 0
    for i, c in enumerate(cases['cases']):
        PAGES[str(i)] = c['html']
        got = landed(chrome, 'http://127.0.0.1:%d/case/%d' % (port, i))
        if write:
            c['chrome'] = got
        elif got != c['chrome']:
            bad += 1
            print('DIFF %s: %r != %r' % (c['name'], got, c['chrome']))
        print('%-60s %s' % (c['name'][:60], got))
    if write:
        cases['chrome_version'] = subprocess.run([chrome, '--version'], capture_output=True, text=True, encoding="utf-8").stdout.strip()
        json.dump(cases, open(path, 'w', encoding="utf-8"), indent=1)
    srv.shutdown()
    sys.exit(1 if bad else 0)


if __name__ == '__main__':
    main()
