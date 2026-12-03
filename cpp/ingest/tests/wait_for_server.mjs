// Wait for the local SSE fixture server (tests/sse_server.js) to accept
// TCP connections before the watcher integration test runs. Removes the
// start-up race that made `make check` flaky on loaded CI runners
// (the previous fixed `sleep 1` was not always enough).

import net from 'node:net';

const HOST = '127.0.0.1';
const PORT = 8791;

function tryOnce() {
  return new Promise((resolve) => {
    const s = net.connect(PORT, HOST);
    s.once('connect', () => { s.destroy(); resolve(true); });
    s.once('error', () => { s.destroy(); resolve(false); });
    setTimeout(() => { s.destroy(); resolve(false); }, 1000);
  });
}

for (let i = 0; i < 30; i++) {
  if (await tryOnce()) {
    process.exit(0);
  }
  await new Promise((r) => setTimeout(r, 500));
}
console.error(`fixture server did not become ready on ${HOST}:${PORT}`);
process.exit(1);
