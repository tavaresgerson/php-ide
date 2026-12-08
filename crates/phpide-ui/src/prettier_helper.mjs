// PHP IDE's Prettier helper: runs the Prettier the project installed
// (2 or 3) for the IDE, so files are formatted exactly as `prettier --write`
// formats them, with the project's configuration, plugins and ignore files.
//
// Usage: node prettier_helper.mjs <project root>
//
// Protocol: one JSON object per line on stdin and stdout.
//   startup  → {"ready":true,"version":"3.3.3","path":"…/node_modules/prettier"}
//              {"ready":false,"error":"…"}            (no Prettier to load)
//   {"id":1,"method":"format","file":"/abs/a.ts","text":"…",
//    "rangeStart":0,"rangeEnd":10}                     (range: optional)
//            → {"id":1,"formatted":"…"}
//            → {"id":1,"ignored":true}                 (.prettierignore)
//            → {"id":1,"unsupported":true}             (no parser for the file)
//            → {"id":1,"error":"SyntaxError: …"}
//   {"id":2,"method":"info","file":"/abs/a.ts"}
//            → {"id":2,"ignored":false,"parser":"typescript"}
//
// Offsets are JavaScript string offsets (UTF-16 code units).

import { createRequire } from 'node:module';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const root = process.argv[2] || process.cwd();
const write = (message) => process.stdout.write(JSON.stringify(message) + '\n');

/** The directory of the project's `prettier` package. */
function prettierDir(require) {
  let dir = dirname(require.resolve('prettier'));
  for (let i = 0; i < 4; i += 1) {
    const manifest = join(dir, 'package.json');
    if (existsSync(manifest)) {
      try {
        if (JSON.parse(readFileSync(manifest, 'utf8')).name === 'prettier') return dir;
      } catch {
        // keep looking
      }
    }
    dir = dirname(dir);
  }
  throw new Error('the prettier package has no package.json');
}

async function load() {
  const require = createRequire(join(root, 'package.json'));
  const dir = prettierDir(require);
  const version = JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8')).version;
  const major = Number(version.split('.')[0]);
  let api;
  if (major >= 3) {
    const entry = existsSync(join(dir, 'index.mjs')) ? join(dir, 'index.mjs') : require.resolve('prettier');
    const module = await import(pathToFileURL(entry).href);
    api = module.format ? module : module.default;
  } else {
    api = require(dir);
  }
  return { api, version, major, dir };
}

let prettier;
try {
  prettier = await load();
  write({ ready: true, version: prettier.version, path: prettier.dir });
} catch (error) {
  write({ ready: false, error: String(error && error.message ? error.message : error) });
  process.exit(0);
}

const { api, major } = prettier;

/** The ignore files the Prettier CLI reads (3: .gitignore too). */
function ignorePath() {
  const files = (major >= 3 ? ['.gitignore', '.prettierignore'] : ['.prettierignore'])
    .map((name) => join(root, name))
    .filter((file) => existsSync(file));
  if (files.length === 0) return undefined;
  return major >= 3 ? files : files[0];
}

/** Plugins named in the configuration, resolved from the configuration's folder. */
function resolvePlugins(plugins, configFile) {
  if (!Array.isArray(plugins)) return plugins;
  const from = createRequire(configFile || join(root, 'package.json'));
  return plugins.map((plugin) => {
    if (typeof plugin !== 'string') return plugin;
    try {
      return from.resolve(plugin);
    } catch {
      return plugin;
    }
  });
}

async function options(file) {
  const config = (await api.resolveConfig(file, { editorconfig: true, useCache: false })) || {};
  const configFile = api.resolveConfigFile ? await api.resolveConfigFile(file) : null;
  if (config.plugins) config.plugins = resolvePlugins(config.plugins, configFile);
  return config;
}

async function info(file, config) {
  const result = await api.getFileInfo(file, {
    ignorePath: ignorePath(),
    withNodeModules: false,
    resolveConfig: true,
    plugins: config.plugins || [],
  });
  return { ignored: Boolean(result.ignored), parser: result.inferredParser || null };
}

function firstLine(error) {
  const text = String(error && error.message ? error.message : error);
  return text.split('\n')[0];
}

async function handle(request) {
  const { id, method, file } = request;
  try {
    const config = await options(file);
    const about = await info(file, config);
    if (method === 'info') return { id, ...about };
    if (about.ignored) return { id, ignored: true };
    if (!about.parser && !config.parser) return { id, unsupported: true };
    const formatOptions = { ...config, filepath: file };
    if (typeof request.rangeStart === 'number') formatOptions.rangeStart = request.rangeStart;
    if (typeof request.rangeEnd === 'number') formatOptions.rangeEnd = request.rangeEnd;
    const formatted = await api.format(request.text, formatOptions);
    return { id, formatted };
  } catch (error) {
    return { id, error: firstLine(error) };
  }
}

// Requests are answered as they finish; the helper ends when the IDE closes
// its input and the last answer is out.
let pending = 0;
let closed = false;
const lines = createInterface({ input: process.stdin });
lines.on('line', (line) => {
  if (!line.trim()) return;
  let request;
  try {
    request = JSON.parse(line);
  } catch (error) {
    write({ error: 'bad request: ' + firstLine(error) });
    return;
  }
  pending += 1;
  handle(request).then((answer) => {
    write(answer);
    pending -= 1;
    if (closed && pending === 0) process.exit(0);
  });
});
lines.on('close', () => {
  closed = true;
  if (pending === 0) process.exit(0);
});
