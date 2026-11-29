// Generates tests/data/yaml-emitter.txt: documents written the way Bruno
// writes OpenCollection YAML (packages/bruno-filestore/src/formats/yml/utils.ts,
// `stringifyYml`, on the `yaml` library 2.9.x). The Rust emitter must give
// back each document byte for byte after reading it (tests/yaml_emitter.rs).
//
//   NODE_PATH=<dir with yaml@2.9> node yaml-emitter.mjs > yaml-emitter.txt
import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
const YAML = require('yaml');

const BLOCK_KEYS = ['info', 'http', 'graphql', 'grpc', 'websocket', 'mock', 'routes', 'runtime', 'settings', 'examples', 'docs', 'items', 'request'];

const stringifyYml = (obj) => {
  const yamlStr = YAML.stringify(obj, { lineWidth: 0, indent: 2, minContentWidth: 0, defaultStringType: 'PLAIN' });
  const lines = yamlStr.split('\n');
  const result = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (i > 0 && !line.startsWith(' ') && !line.startsWith('\t')) {
      const key = line.split(':')[0];
      if (BLOCK_KEYS.includes(key)) {
        if (result.length > 0 && result[result.length - 1].trim() !== '') result.push('');
      }
    }
    result.push(line);
  }
  return result.join('\n');
};

const strings = [
  '', ' ', 'plain', 'with space', 'trailing space ', ' leading space', 'a: b', 'a:b', 'a #b', 'a#b', '#comment',
  '{{baseUrl}}/users', 'https://example.com/a?b=c&d={{e}}', 'Bearer {{token}}', '-', '- item', '-x', '?', '? x', ':', 'a:',
  'true', 'false', 'True', 'TRUE', 'yes', 'no', 'on', 'null', 'Null', '~', '0', '42', '-7', '+3', '007', '0x1F', '0o17',
  '1.5', '.5', '1.', '1e3', '1.0.0', '.inf', '.nan', 'NaN', 'inf', '2020-01-01', '12:30', "it's", 'say "hi"',
  `both ' and "`, '[a]', 'a [b]', '{a}', 'a, b', '*ref', '&anchor', '!tag', '|pipe', '>gt', '%pct', '@at', '`tick',
  "'quoted'", '"dq"', '---', '--- x', '...', 'a\tb', '\ttab', 'tab\t', 'ç é ü 漢字', 'emoji 🙂', 'bell\x07', 'nul\x00',
  'del\x7f', 'line1\nline2', 'line1\nline2\n', 'line1\nline2\n\n', '\nleading nl', 'trailing nl\n', 'a\n\nb',
  '  indented\nnext', 'x\n  indented', 'x \ny', 'x\n y', 'only\n', '\n', '\n\n', 'json {\n  "a": 1\n}',
  'const a = 1;\nif (a) {\n  console.log("x: y");\n}\n', '---\nfront', 'a\n---\nb', 'a\n...\nb', '#!/bin/sh\necho',
  '\\back\\slash', 'a\\nb', 'C:\\path', 'x'.repeat(200), ('long words ').repeat(30).trim(),
  '\u2028sep', 'nbsp\u00a0x', 'zero\u200bwidth',
];

const cases = [];
const add = (name, obj) => cases.push([name, obj]);

strings.forEach((s, i) => {
  add(`string-${i}`, { value: s, list: [s], nested: { deeper: { v: s } }, items: [{ name: s, value: s }] });
});
strings.slice(0, 60).forEach((s, i) => {
  if (s === '') return;
  const key = {};
  key[s] = 'v';
  add(`key-${i}`, key);
});

add('scalars', { int: 1, neg: -3, zero: 0, float: 1.5, big: 12345678901, t: true, f: false, nul: null, empty: '', emptyList: [], emptyMap: {} });
add('nested-lists', { a: [[1, 2], [], [{ x: 1 }], { y: [] }], b: [{ c: [{ d: 'e' }] }] });
add('list-of-maps-with-multiline', { runtime: { scripts: [{ type: 'before-request', code: 'const a = 1;\nconsole.log(a);' }, { type: 'tests', code: 'test("x", () => {\n  expect(res.status).to.equal(200);\n});\n' }] } });
add('map-in-list-first-collection', { items: [{ info: { name: 'x' }, http: { method: 'GET' } }, { list: [1, 2], after: 'v' }] });

add('request', {
  info: { name: 'Get Users', type: 'http', seq: 1, tags: ['smoke', 'regression'] },
  http: {
    method: 'POST',
    url: '{{baseUrl}}/users/:id?page=1',
    headers: [
      { name: 'Content-Type', value: 'application/json' },
      { name: 'Authorization', value: 'Bearer {{token}}', disabled: true },
      { name: 'X-Desc', value: 'v', description: 'A header: with a colon' },
    ],
    params: [
      { name: 'page', value: '1', type: 'query' },
      { name: 'id', value: '42', type: 'path' },
    ],
    body: { type: 'json', data: '{\n  "name": "John",\n  "age": 30\n}' },
    auth: { type: 'bearer', token: '{{token}}' },
  },
  runtime: {
    variables: [{ name: 'userId', value: '1' }, { name: 'off', value: 'x', disabled: true }],
    scripts: [
      { type: 'before-request', code: "req.setHeader('x', 'y');" },
      { type: 'after-response', code: 'bru.setVar("token", res.body.token);\n' },
      { type: 'tests', code: 'test("ok", function () {\n  expect(res.status).to.equal(200);\n});' },
    ],
    assertions: [
      { expression: 'res.status', operator: 'eq', value: '200' },
      { expression: 'res.body.name', operator: 'isString' },
      { expression: 'res.body.items', operator: 'length', value: '3', disabled: true },
    ],
    actions: [
      { type: 'set-variable', phase: 'after-response', selector: { expression: 'res.body.token', method: 'jsonq' }, variable: { name: 'token', scope: 'runtime' } },
    ],
  },
  settings: { encodeUrl: true, timeout: 0, followRedirects: true, maxRedirects: 5, forwardAuthorizationHeader: true },
  docs: '# Users\n\nLists the users.\n',
});
add('request-forms', {
  info: { name: 'Forms', type: 'http', seq: 2 },
  http: {
    method: 'PUT',
    url: 'https://httpbin.org/anything',
    body: { type: 'multipart-form', data: [
      { name: 'file', type: 'file', value: ['a.png', 'b.png'], contentType: 'image/png' },
      { name: 'text', type: 'text', value: 'hello' },
      { name: 'empty', type: 'file', value: [] },
    ] },
    auth: 'inherit',
  },
  settings: { encodeUrl: false, timeout: 3000, followRedirects: false, maxRedirects: 0, forwardAuthorizationHeader: true },
});
add('request-oauth2', {
  info: { name: 'OAuth', type: 'http', seq: 3 },
  http: {
    method: 'GET',
    url: '{{host}}/me',
    auth: {
      type: 'oauth2', flow: 'client_credentials', accessTokenUrl: '{{host}}/token',
      credentials: { clientId: 'id', clientSecret: '{{secret}}', placement: 'basic_auth_header' },
      scope: 'read write',
      tokenConfig: { id: 'credentials', placement: { header: 'Bearer' }, source: 'access_token' },
      settings: { autoFetchToken: true, autoRefreshToken: false },
    },
  },
});
add('collection', { opencollection: '1.0.0', info: { name: 'My API' }, request: { headers: [{ name: 'X-App', value: 'phpide' }], auth: { type: 'basic', username: 'u', password: '{{pass}}' } }, docs: { content: 'Docs\n', type: 'text/markdown' }, bundled: false, extensions: {} });
add('environment', { name: 'Local', color: '#ff0000', variables: [{ name: 'host', value: 'http://localhost:8080' }, { secret: true, name: 'token' }, { name: 'n', value: { type: 'number', data: '5' } }] });
add('folder', { info: { name: 'Users', type: 'folder', seq: 1 }, request: { scripts: [{ type: 'before-request', code: 'x' }] } });

for (const [name, obj] of cases) {
  process.stdout.write(`=== ${name}\n`);
  process.stdout.write(stringifyYml(obj));
  process.stdout.write(`\u001e\n`);
}
