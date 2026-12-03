// Local SSE fixture server for the watcher integration test.
// Serves two payment events (one relevant deposit, one other-direction
// payment, one relevant deposit) over plain HTTP, then closes.

const http = require('http');

const account = 'GHCUSTOMERWALLET0000000000000000000000000000000';
const other = 'GOTHERWALLET000000000000000000000000000000000000';

const payments = [
  {
    id: '1001',
    paging_token: '1001',
    type: 'payment',
    from: other,
    to: account,
    asset_type: 'credit_alphanum4',
    asset_code: 'PESA',
    asset_issuer: 'GISSUERACCOUNT0000000000000000000000000000000000000000',
    amount: '25.0000000',
    transaction_hash: 'aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111',
  },
  {
    id: '1002',
    paging_token: '1002',
    type: 'payment',
    from: account,
    to: other,
    asset_type: 'native',
    asset_code: '',
    asset_issuer: '',
    amount: '3.0000000',
    transaction_hash: 'bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222',
  },
  {
    id: '1003',
    paging_token: '1003',
    type: 'payment',
    from: other,
    to: account,
    asset_type: 'credit_alphanum4',
    asset_code: 'PESA',
    asset_issuer: 'GISSUERACCOUNT0000000000000000000000000000000000000000',
    amount: '10.0000000',
    transaction_hash: 'cccc3333cccc3333cccc3333cccc3333cccc3333cccc3333cccc3333cccc3333',
  },
];

const server = http.createServer((req, res) => {
  res.writeHead(200, {
    'Content-Type': 'text/event-stream',
    'Cache-Control': 'no-cache',
    Connection: 'close',
  });
  let i = 0;
  const send = () => {
    if (i >= payments.length) {
      res.end();
      server.close();
      return;
    }
    const p = payments[i++];
    res.write(`event: message\n`);
    res.write(`id: ${p.paging_token}\n`);
    res.write(`data: ${JSON.stringify(p)}\n\n`);
    setTimeout(send, 150);
  };
  setTimeout(send, 100);
});

server.listen(8791, '127.0.0.1', () => console.log('sse fixture server on :8791'));
