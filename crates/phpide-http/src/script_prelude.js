// Bruno's script API for the IDE (Phase 20): req, res, bru, test, expect,
// console — the parts that work without Node. Rust puts the input in
// `__input` (JSON) and the scripts' sources in it; `__run()` runs them in
// order and `__output()` gives back what they did (JSON).
"use strict";

const __in = JSON.parse(__input);
const __out = {
  logs: [],
  tests: [],
  asserts: [],
  errors: [],
  next: null,
  skip: false,
  stop: false,
  resBody: undefined,
  resBodySet: false,
};
const __vars = Object.assign(
  { runtime: {}, request: {}, folder: {}, env: {}, collection: {}, process: {} },
  __in.vars || {},
);
const __has = (o, k) => o !== null && o !== undefined && Object.prototype.hasOwnProperty.call(o, k);
// A collection run's iteration (L-30): its row of the data file, which
// `{{name}}` sees before every other variable, as in Bruno.
const __iteration = Object.assign({ index: undefined, total: undefined, data: {} }, __in.iteration || {});
if (__iteration.data === null || typeof __iteration.data !== "object") __iteration.data = {};
// Milliseconds, finer than Date.now() (tests' and assertions' durations).
const __clock = typeof __now === "function" ? __now : () => Date.now();
// Which scripts run now: "script" (pre-request or post-response) or "tests".
let __stage = "script";

// ---------------------------------------------------------------------------
// Values and messages

function __inspect(v, depth) {
  depth = depth || 0;
  if (typeof v === "string") return "'" + v + "'";
  if (v === undefined) return "undefined";
  if (v === null) return "null";
  if (typeof v === "function") return "[Function" + (v.name ? ": " + v.name : "") + "]";
  if (typeof v === "number" || typeof v === "boolean" || typeof v === "bigint") return String(v);
  if (v instanceof RegExp) return String(v);
  if (v instanceof Date) return v.toISOString();
  if (depth > 2) return Array.isArray(v) ? "[Array]" : "[Object]";
  if (Array.isArray(v)) {
    const items = v.slice(0, 10).map((x) => __inspect(x, depth + 1));
    if (v.length > 10) items.push("… " + (v.length - 10) + " more items");
    return "[ " + items.join(", ") + " ]";
  }
  const keys = Object.keys(v);
  if (keys.length === 0) return "{}";
  const parts = keys.slice(0, 10).map((k) => (/^[A-Za-z_$][\w$]*$/.test(k) ? k : "'" + k + "'") + ": " + __inspect(v[k], depth + 1));
  if (keys.length > 10) parts.push("…");
  return "{ " + parts.join(", ") + " }";
}

function __message(e) {
  if (e && typeof e === "object" && "message" in e) return String(e.message);
  return String(e);
}

// Where an error happened: the file and line of each frame of its stack.
function __frames(e) {
  const out = [];
  for (const line of String((e && e.stack) || "").split("\n")) {
    const m = /([^\s()]+?):(\d+)(?::\d+)?\)?\s*$/.exec(line);
    if (m) out.push({ file: m[1], line: Number(m[2]) });
  }
  return out;
}

// The file and the line before the first line of a script's body (set by
// __run from a probe), so an error's line is the line in the script.
let __origin = null;
function __line(e) {
  if (!__origin) return null;
  const frame = __frames(e).find((f) => f.file === __origin.file);
  if (!frame) return null;
  const n = frame.line - __origin.line;
  return n > 0 ? n : null;
}

// ---------------------------------------------------------------------------
// Variables

function __lookup(name) {
  if (name.startsWith("process.env.")) return __vars.process[name.slice(12)];
  for (const layer of [__iteration.data, __vars.runtime, __vars.request, __vars.folder, __vars.env, __vars.collection]) {
    if (__has(layer, name)) return layer[name];
  }
  return undefined;
}

function __text(v) {
  if (typeof v === "string") return v;
  if (v === undefined) return "";
  if (typeof v === "object") return JSON.stringify(v);
  return String(v);
}

function __interpolate(text) {
  if (typeof text !== "string") return text;
  let current = text;
  for (let i = 0; i < 5 && current.includes("{{"); i++) {
    const next = current.replace(/\{\{([^{}]+?)\}\}/g, (m, n) => {
      const v = __lookup(n.trim());
      return v === undefined ? m : __text(v);
    });
    if (next === current) break;
    current = next;
  }
  return current;
}

const __validName = (key) => /^[\w\-.]+$/.test(key);

// ---------------------------------------------------------------------------
// expect: the common part of Chai's BDD style (and chai-string's
// startWith/endWith)

// `actual` and `expected` as Chai sets them (Bruno's report shows them
// for a failed test with `--sandbox developer`).
class AssertionError extends Error {
  constructor(message, props) {
    super(message);
    this.name = "AssertionError";
    if (props) Object.assign(this, props);
  }
}

function __type(v) {
  if (v === null) return "null";
  if (Array.isArray(v)) return "array";
  if (v instanceof RegExp) return "regexp";
  if (v instanceof Date) return "date";
  if (v instanceof Map) return "map";
  if (v instanceof Set) return "set";
  if (v instanceof Error) return "error";
  if (typeof Promise !== "undefined" && v instanceof Promise) return "promise";
  return typeof v;
}

function __deepEqual(a, b) {
  if (a === b) return true;
  if (typeof a === "number" && typeof b === "number") return Number.isNaN(a) && Number.isNaN(b);
  const ta = __type(a);
  if (ta !== __type(b)) return false;
  if (ta === "array") return a.length === b.length && a.every((x, i) => __deepEqual(x, b[i]));
  if (ta === "date") return a.getTime() === b.getTime();
  if (ta === "regexp") return String(a) === String(b);
  if (ta === "object") {
    const ka = Object.keys(a);
    const kb = Object.keys(b);
    return ka.length === kb.length && ka.every((k) => __has(b, k) && __deepEqual(a[k], b[k]));
  }
  return false;
}

function __lengthOf(v) {
  if (v instanceof Map || v instanceof Set) return v.size;
  if (v === null || v === undefined || v.length === undefined) {
    throw new AssertionError("expected " + __inspect(v) + " to have property 'length'");
  }
  return v.length;
}

function __isNumberLike(v) {
  return typeof v === "number" || v instanceof Date;
}

class Assertion {
  constructor(obj, message) {
    this._obj = obj;
    this._message = message;
    this._flags = {};
  }

  _assert(ok, positive, negative, expected, actual) {
    const negate = !!this._flags.negate;
    if (negate ? ok : !ok) {
      let m = negate ? negative : positive;
      m = m
        .replace(/#\{this\}/g, () => __inspect(this._obj))
        .replace(/#\{exp\}/g, () => __inspect(expected))
        .replace(/#\{act\}/g, () => __inspect(actual === undefined ? this._obj : actual));
      throw new AssertionError(this._message ? this._message + ": " + m : m, {
        actual: actual === undefined ? this._obj : actual,
        expected,
      });
    }
    return this;
  }

  // Language chains.
  get to() { return this; }
  get be() { return this; }
  get been() { return this; }
  get is() { return this; }
  get that() { return this; }
  get which() { return this; }
  get and() { return this; }
  get has() { return this; }
  get have() { return this; }
  get with() { return this; }
  get at() { return this; }
  get of() { return this; }
  get same() { return this; }
  get but() { return this; }
  get does() { return this; }
  get still() { return this; }
  get also() { return this; }
  get not() { this._flags.negate = !this._flags.negate; return this; }
  get deep() { this._flags.deep = true; return this; }
  get own() { this._flags.own = true; return this; }
  get all() { this._flags.all = true; return this; }
  get any() { this._flags.any = true; return this; }
  get nested() { this._flags.nested = true; return this; }
  get ordered() { this._flags.ordered = true; return this; }

  // Properties that assert.
  get ok() { return this._assert(!!this._obj, "expected #{this} to be truthy", "expected #{this} to be falsy"); }
  get true() { return this._assert(this._obj === true, "expected #{this} to be true", "expected #{this} to be false", !this._flags.negate); }
  get false() { return this._assert(this._obj === false, "expected #{this} to be false", "expected #{this} to be true", !!this._flags.negate); }
  get null() { return this._assert(this._obj === null, "expected #{this} to be null", "expected #{this} not to be null"); }
  get undefined() { return this._assert(this._obj === undefined, "expected #{this} to be undefined", "expected #{this} not to be undefined"); }
  get NaN() { return this._assert(Number.isNaN(this._obj), "expected #{this} to be NaN", "expected #{this} not to be NaN"); }
  get exist() { return this._assert(this._obj !== null && this._obj !== undefined, "expected #{this} to exist", "expected #{this} to not exist"); }
  get exists() { return this.exist; }
  get finite() { return this._assert(typeof this._obj === "number" && isFinite(this._obj), "expected #{this} to be a finite number", "expected #{this} to not be a finite number"); }
  get json() {
    const o = this._obj;
    const isJson = typeof o === "object" && o !== null && !Array.isArray(o) && Object.getPrototypeOf(o) === Object.prototype;
    return this._assert(isJson, "expected #{this} to be JSON", "expected #{this} to not be JSON");
  }
  get empty() {
    const o = this._obj;
    let size;
    if (typeof o === "string" || Array.isArray(o)) size = o.length;
    else if (o instanceof Map || o instanceof Set) size = o.size;
    else if (o !== null && typeof o === "object") size = Object.keys(o).length;
    else throw new TypeError(".empty was passed non-string primitive " + __inspect(o));
    return this._assert(size === 0, "expected #{this} to be empty", "expected #{this} not to be empty");
  }

  // Chainable methods: callable, and chains on.
  get length() { return this._chainable("_lengthOf", () => { this._flags.doLength = true; }); }
  get lengthOf() { return this.length; }
  get include() { return this._chainable("_include", () => { this._flags.contains = true; }); }
  get includes() { return this.include; }
  get contain() { return this.include; }
  get contains() { return this.include; }
  get a() { return this._chainable("_a"); }
  get an() { return this.a; }

  _chainable(method, flag) {
    if (flag) flag();
    const self = this;
    const fn = function (...args) { return self[method](...args); };
    Object.setPrototypeOf(fn, self);
    return fn;
  }

  _subject(label) {
    if (this._flags.doLength) return __lengthOf(this._obj);
    return this._obj;
  }

  _a(type) {
    const t = String(type).toLowerCase();
    const article = /^[aeiou]/.test(t) ? "an " : "a ";
    return this._assert(__type(this._obj) === t, "expected #{this} to be " + article + t, "expected #{this} not to be " + article + t);
  }

  equal(expected, message) {
    if (message) this._message = message;
    if (this._flags.deep) return this.eql(expected);
    const subject = this._subject();
    return this._assert(subject === expected, "expected #{act} to equal #{exp}", "expected #{act} to not equal #{exp}", expected, subject);
  }
  equals(e, m) { return this.equal(e, m); }
  eq(e, m) { return this.equal(e, m); }
  eql(expected) {
    return this._assert(__deepEqual(this._obj, expected), "expected #{this} to deeply equal #{exp}", "expected #{this} to not deeply equal #{exp}", expected);
  }
  eqls(e) { return this.eql(e); }

  _compare(n, op, word) {
    const subject = this._subject();
    if (!this._flags.doLength && (!__isNumberLike(subject) || !__isNumberLike(n))) {
      throw new AssertionError("expected " + __inspect(subject) + " to be a number or a date");
    }
    const ok = op(subject, n);
    const what = this._flags.doLength ? "expected #{this} to have a length " : "expected #{act} to be ";
    return this._assert(ok, what + word + " #{exp}", what.replace(" to ", " to not ") + word + " #{exp}", n, subject);
  }
  above(n) { return this._compare(n, (a, b) => a > b, "above"); }
  gt(n) { return this.above(n); }
  greaterThan(n) { return this.above(n); }
  least(n) { return this._compare(n, (a, b) => a >= b, "at least"); }
  gte(n) { return this.least(n); }
  greaterThanOrEqual(n) { return this.least(n); }
  below(n) { return this._compare(n, (a, b) => a < b, "below"); }
  lt(n) { return this.below(n); }
  lessThan(n) { return this.below(n); }
  most(n) { return this._compare(n, (a, b) => a <= b, "at most"); }
  lte(n) { return this.most(n); }
  lessThanOrEqual(n) { return this.most(n); }
  within(start, finish) {
    const subject = this._subject();
    if (!this._flags.doLength && (!__isNumberLike(subject) || !__isNumberLike(start) || !__isNumberLike(finish))) {
      throw new AssertionError("expected " + __inspect(subject) + " to be a number or a date");
    }
    const range = start + ".." + finish;
    return this._assert(subject >= start && subject <= finish, "expected #{act} to be within " + range, "expected #{act} to not be within " + range, undefined, subject);
  }
  closeTo(expected, delta) {
    return this._assert(Math.abs(this._obj - expected) <= delta, "expected #{this} to be close to " + expected + " +/- " + delta, "expected #{this} not to be close to " + expected + " +/- " + delta);
  }
  approximately(e, d) { return this.closeTo(e, d); }
  _lengthOf(n) {
    const len = __lengthOf(this._obj);
    return this._assert(len === n, "expected #{this} to have a length of #{exp} but got " + len, "expected #{this} to not have a length of #{exp}", n);
  }
  match(re) {
    const ok = re instanceof RegExp ? re.exec(this._obj) !== null : new RegExp(re).exec(this._obj) !== null;
    return this._assert(ok, "expected #{this} to match " + re, "expected #{this} not to match " + re);
  }
  matches(re) { return this.match(re); }
  string(sub) {
    return this._assert(typeof this._obj === "string" && this._obj.includes(sub), "expected #{this} to contain #{exp}", "expected #{this} to not contain #{exp}", sub);
  }
  startWith(prefix) {
    return this._assert(typeof this._obj === "string" && this._obj.startsWith(prefix), "expected #{this} to start with #{exp}", "expected #{this} not to start with #{exp}", prefix);
  }
  startsWith(p) { return this.startWith(p); }
  endWith(suffix) {
    return this._assert(typeof this._obj === "string" && this._obj.endsWith(suffix), "expected #{this} to end with #{exp}", "expected #{this} not to end with #{exp}", suffix);
  }
  endsWith(s) { return this.endWith(s); }
  _include(val) {
    const o = this._obj;
    const same = this._flags.deep ? __deepEqual : (a, b) => a === b;
    let ok;
    if (typeof o === "string") ok = o.includes(val);
    else if (Array.isArray(o)) ok = o.some((x) => same(x, val));
    else if (o instanceof Set) ok = [...o].some((x) => same(x, val));
    else if (o instanceof Map) ok = [...o.values()].some((x) => same(x, val));
    else if (o !== null && typeof o === "object" && val !== null && typeof val === "object") {
      ok = Object.keys(val).every((k) => __has(o, k) && same(o[k], val[k]));
    } else {
      throw new AssertionError("the given combination of arguments (" + __type(o) + " and " + __type(val) + ") is invalid for this assertion");
    }
    return this._assert(ok, "expected #{this} to include #{exp}", "expected #{this} to not include #{exp}", val);
  }
  oneOf(list) {
    const same = this._flags.deep ? __deepEqual : (a, b) => a === b;
    const ok = Array.isArray(list) && list.some((x) => same(x, this._obj));
    return this._assert(ok, "expected #{this} to be one of #{exp}", "expected #{this} to not be one of #{exp}", list);
  }
  members(set) {
    const o = this._obj;
    const same = this._flags.deep ? __deepEqual : (a, b) => a === b;
    const has = (arr, x) => arr.some((y) => same(x, y));
    const ok = this._flags.contains
      ? set.every((x) => has(o, x))
      : o.length === set.length && set.every((x) => has(o, x)) && o.every((x) => has(set, x));
    return this._assert(ok, "expected #{this} to have the same members as #{exp}", "expected #{this} to not have the same members as #{exp}", set);
  }
  property(name, ...rest) {
    const o = this._obj;
    let has;
    let value;
    if (this._flags.nested) {
      value = __query(o, String(name));
      has = value !== undefined;
    } else {
      has = o !== null && o !== undefined && (this._flags.own ? __has(o, name) : name in Object(o));
      value = has ? o[name] : undefined;
    }
    if (rest.length === 0) {
      this._assert(has, "expected #{this} to have property " + __inspect(name), "expected #{this} to not have property " + __inspect(name));
    } else {
      const expected = rest[0];
      const ok = has && (this._flags.deep ? __deepEqual(value, expected) : value === expected);
      this._assert(ok, "expected #{this} to have property " + __inspect(name) + " of #{exp}, but got #{act}", "expected #{this} to not have property " + __inspect(name) + " of #{act}", expected, value);
    }
    this._obj = value;
    this._flags.negate = false;
    return this;
  }
  ownProperty(name, ...rest) { this._flags.own = true; return this.property(name, ...rest); }
  haveOwnProperty(name, ...rest) { return this.ownProperty(name, ...rest); }
  keys(...args) {
    let keys = args.length === 1 && Array.isArray(args[0]) ? args[0] : args;
    if (args.length === 1 && args[0] !== null && typeof args[0] === "object" && !Array.isArray(args[0])) keys = Object.keys(args[0]);
    const actual = this._obj instanceof Map ? [...this._obj.keys()] : Object.keys(this._obj || {});
    let ok;
    if (this._flags.any) ok = keys.some((k) => actual.includes(k));
    else if (this._flags.contains) ok = keys.every((k) => actual.includes(k));
    else ok = keys.length === actual.length && keys.every((k) => actual.includes(k));
    return this._assert(ok, "expected #{this} to have keys " + __inspect(keys), "expected #{this} to not have keys " + __inspect(keys));
  }
  key(...args) { return this.keys(...args); }
  instanceOf(ctor) {
    return this._assert(this._obj instanceof ctor, "expected #{this} to be an instance of " + (ctor && ctor.name), "expected #{this} to not be an instance of " + (ctor && ctor.name));
  }
  instanceof(ctor) { return this.instanceOf(ctor); }
  satisfy(fn) {
    return this._assert(!!fn(this._obj), "expected #{this} to satisfy " + __inspect(fn), "expected #{this} to not satisfy " + __inspect(fn));
  }
  satisfies(fn) { return this.satisfy(fn); }
  throw(expected) {
    let thrown = null;
    try { this._obj(); } catch (e) { thrown = e; }
    let ok = thrown !== null;
    if (ok && typeof expected === "string") ok = __message(thrown).includes(expected);
    if (ok && expected instanceof RegExp) ok = expected.test(__message(thrown));
    return this._assert(ok, "expected #{this} to throw", "expected #{this} to not throw");
  }
  throws(e) { return this.throw(e); }
}

function expect(obj, message) {
  return new Assertion(obj, message);
}
expect.fail = (message) => {
  throw new AssertionError(message || "expect.fail()");
};

const assert = (ok, message) => expect(ok, message).to.be.ok;
assert.ok = (v, m) => expect(v, m).to.be.ok;
assert.equal = (a, b, m) => {
  if (a != b) throw new AssertionError(m || "expected " + __inspect(a) + " to equal " + __inspect(b), { actual: a, expected: b });
};
assert.notEqual = (a, b, m) => {
  if (a == b) throw new AssertionError(m || "expected " + __inspect(a) + " to not equal " + __inspect(b), { actual: a, expected: b });
};
assert.strictEqual = (a, b, m) => expect(a, m).to.equal(b);
assert.notStrictEqual = (a, b, m) => expect(a, m).to.not.equal(b);
assert.deepEqual = (a, b, m) => expect(a, m).to.eql(b);
assert.isTrue = (v, m) => expect(v, m).to.be.true;
assert.isFalse = (v, m) => expect(v, m).to.be.false;
assert.isDefined = (v, m) => expect(v, m).to.not.be.undefined;
assert.isUndefined = (v, m) => expect(v, m).to.be.undefined;
assert.isNull = (v, m) => expect(v, m).to.be.null;
assert.include = (a, b, m) => expect(a, m).to.include(b);
assert.fail = (m) => { throw new AssertionError(m || "assert.fail()"); };

// ---------------------------------------------------------------------------
// res, req, bru

function __query(data, path) {
  if (typeof path !== "string" || path === "") return data;
  if (path.startsWith("..")) {
    const key = path.slice(2);
    const found = [];
    const walk = (v) => {
      if (v === null || typeof v !== "object") return;
      if (__has(v, key)) found.push(v[key]);
      for (const k of Object.keys(v)) walk(v[k]);
    };
    walk(data);
    return found;
  }
  const parts = [];
  path.replace(/[^.[\]]+|\[(\d+)\]|\['([^']*)'\]|\["([^"]*)"\]/g, (m, i, s1, s2) => {
    parts.push(i !== undefined ? Number(i) : s1 !== undefined ? s1 : s2 !== undefined ? s2 : m);
  });
  let v = data;
  for (const p of parts) {
    if (v === null || v === undefined) return undefined;
    v = v[p];
  }
  return v;
}

const __resIn = __in.res;
const res = __resIn
  ? (() => {
      const r = function (path) {
        return __query(r.body, path);
      };
      const headers = __resIn.headers || {};
      r.status = __resIn.status;
      r.statusText = __resIn.statusText;
      r.headers = headers;
      r.body = __resIn.body;
      r.responseTime = __resIn.responseTime;
      r.url = __resIn.url;
      r.getStatus = () => r.status;
      r.getStatusText = () => r.statusText;
      r.getHeader = (name) => headers[String(name).toLowerCase()];
      r.getHeaders = () => headers;
      r.getBody = () => r.body;
      r.setBody = (body) => {
        r.body = body;
        __out.resBody = body;
        __out.resBodySet = true;
      };
      r.getResponseTime = () => r.responseTime;
      r.getUrl = () => r.url;
      r.getSize = () => __resIn.size || { body: 0, headers: 0, total: 0 };
      return r;
    })()
  : undefined;

const __reqIn = __in.req || { url: "", method: "GET", headers: [] };
function __url() {
  const m = /^(?:([a-zA-Z][\w+.-]*):\/\/)?([^/?#]*)([^?#]*)(?:\?([^#]*))?/.exec(__reqIn.url || "") || [];
  return { host: m[2] || "", path: m[3] || "", query: m[4] || "" };
}
const req = {
  getUrl: () => __reqIn.url,
  setUrl: (url) => { __reqIn.url = String(url); },
  getHost: () => __url().host,
  getPath: () => __url().path,
  getQueryString: () => __url().query,
  getPathParams: () => {
    const out = {};
    for (const [k, v] of __reqIn.pathParams || []) out[k] = v;
    return out;
  },
  getMethod: () => __reqIn.method,
  setMethod: (m) => { __reqIn.method = String(m).toUpperCase(); },
  getName: () => __reqIn.name,
  getAuthMode: () => __reqIn.authMode,
  getTags: () => __reqIn.tags || [],
  getHeader: (name) => {
    const h = __reqIn.headers.find(([k]) => k.toLowerCase() === String(name).toLowerCase());
    return h ? h[1] : undefined;
  },
  getHeaders: () => {
    const out = {};
    for (const [k, v] of __reqIn.headers) out[k] = v;
    return out;
  },
  setHeader: (name, value) => {
    req.deleteHeader(name);
    __reqIn.headers.push([String(name), __text(value)]);
  },
  setHeaders: (obj) => {
    __reqIn.headers = Object.keys(obj || {}).map((k) => [k, __text(obj[k])]);
  },
  deleteHeader: (name) => {
    __reqIn.headers = __reqIn.headers.filter(([k]) => k.toLowerCase() !== String(name).toLowerCase());
  },
  deleteHeaders: (names) => { for (const n of names || []) req.deleteHeader(n); },
  getBody: () => __reqIn.body,
  setBody: (body) => { __reqIn.body = body; __reqIn.bodySet = true; },
  getTimeout: () => __reqIn.timeout,
  setTimeout: (ms) => { __reqIn.timeout = Number(ms); },
  setMaxRedirects: (n) => { __reqIn.maxRedirects = Number(n); },
  getExecutionMode: () => __in.mode || "standalone",
  onFail: () => {},
  disableParsingResponseJson: () => {},
};
for (const [prop, get, set] of [
  ["url", req.getUrl, req.setUrl],
  ["method", req.getMethod, req.setMethod],
  ["headers", req.getHeaders, req.setHeaders],
  ["body", req.getBody, req.setBody],
  ["timeout", req.getTimeout, req.setTimeout],
]) {
  Object.defineProperty(req, prop, { get, set, enumerable: true });
}

function __setVar(scope, key, value, check) {
  if (check && !__validName(key)) {
    throw new Error("Variable \"" + key + "\" contains invalid characters! Names must only contain alpha-numeric characters, \"-\", \"_\", \".\"");
  }
  __vars[scope][key] = value;
  (__out.changed = __out.changed || {})[scope] = true;
}

const bru = {
  cwd: () => __in.cwd || "",
  getEnvName: () => __in.envName || undefined,
  getCollectionName: () => __in.collectionName || "",
  getProcessEnv: (key) => __vars.process[key],
  hasEnvVar: (key) => __has(__vars.env, key),
  getEnvVar: (key) => __interpolate(__vars.env[key]),
  setEnvVar: (key, value) => {
    if (!key) throw new Error("Creating a env variable without specifying a name is not allowed.");
    __setVar("env", key, value, false);
  },
  deleteEnvVar: (key) => { delete __vars.env[key]; (__out.changed = __out.changed || {}).env = true; },
  getAllEnvVars: () => Object.assign({}, __vars.env),
  deleteAllEnvVars: () => { __vars.env = {}; (__out.changed = __out.changed || {}).env = true; },
  getGlobalEnvVar: () => undefined,
  hasGlobalEnvVar: () => false,
  setGlobalEnvVar: () => {},
  getAllGlobalEnvVars: () => ({}),
  hasVar: (key) => __has(__vars.runtime, key),
  getVar: (key) => {
    if (!__validName(key)) {
      throw new Error("Variable \"" + key + "\" contains invalid characters! Names must only contain alpha-numeric characters, \"-\", \"_\", \".\"");
    }
    return __vars.runtime[key];
  },
  setVar: (key, value) => {
    if (!key) throw new Error("Creating a variable without specifying a name is not allowed.");
    __setVar("runtime", key, value, true);
  },
  deleteVar: (key) => { delete __vars.runtime[key]; (__out.changed = __out.changed || {}).runtime = true; },
  deleteAllVars: () => { __vars.runtime = {}; (__out.changed = __out.changed || {}).runtime = true; },
  getAllVars: () => Object.assign({}, __vars.runtime),
  hasCollectionVar: (key) => __has(__vars.collection, key),
  getCollectionVar: (key) => __interpolate(__vars.collection[key]),
  setCollectionVar: (key, value) => { __vars.collection[key] = value; },
  deleteCollectionVar: (key) => { delete __vars.collection[key]; },
  deleteAllCollectionVars: () => { __vars.collection = {}; },
  getFolderVar: (key) => __interpolate(__vars.folder[key]),
  getRequestVar: (key) => __interpolate(__vars.request[key]),
  getSecretVar: () => undefined,
  interpolate: (text) => __interpolate(text),
  isSafeMode: () => true,
  sleep: (ms) => new Promise((resolve) => { __sleep(Number(ms) || 0); resolve(); }),
  setNextRequest: (name) => { __out.next = { name: name === null || name === undefined ? null : String(name) }; },
  runner: {
    setNextRequest: (name) => { __out.next = { name: name === null || name === undefined ? null : String(name) }; },
    skipRequest: () => { __out.skip = true; },
    stopExecution: () => { __out.stop = true; },
    // The data file's row of this iteration; changes last for it only.
    iterationData: {
      get: (key) => (key ? __iteration.data[key] : __iteration.data),
      set: (key, value) => { __iteration.data[key] = value; __out.iterationDataSet = true; },
      has: (key) => key in __iteration.data,
      unset: (key) => { if (__iteration.data[key]) { delete __iteration.data[key]; __out.iterationDataSet = true; } },
      stringify: () => JSON.stringify(__iteration.data),
    },
    iterationIndex: __iteration.index,
    totalIterations: __iteration.total,
  },
  getTestResults: () => __out.tests.slice(),
  getAssertionResults: () => __out.asserts.slice(),
  sendRequest: () => { throw new Error("bru.sendRequest is not supported by the IDE yet"); },
  runRequest: () => { throw new Error("bru.runRequest is not supported by the IDE yet"); },
};

const __log = (level) => (...args) => {
  __out.logs.push({ level, text: args.map((a) => (typeof a === "string" ? a : __inspect(a))).join(" ") });
};
const console = {
  log: __log("log"),
  info: __log("info"),
  warn: __log("warn"),
  error: __log("error"),
  debug: __log("debug"),
};

// A failed test as Bruno's `test()` records it in its developer sandbox:
// Chai's `actual` and `expected`, the stack and the error's name.
function __failed(result, e) {
  result.status = "fail";
  result.error = __message(e);
  const isAssertion = e instanceof AssertionError;
  if (isAssertion && e.actual !== undefined) result.actual = e.actual;
  if (isAssertion && e.expected !== undefined) result.expected = e.expected;
  const name = (e && e.name) || (isAssertion ? "AssertionError" : "Error");
  if (e && e.stack) result.stack = name + ": " + (e.message || "") + "\n" + String(e.stack).replace(/\n$/, "");
  result.errorName = name;
}

// test(): recorded when it settles, as Bruno's `async` test() does — a body
// that throws at once right away, any other after `await` (a microtask
// later): `test('a', ok); test('b', fails)` records b, then a. Async
// bodies are awaited before the phase ends.
const __pending = [];
function test(description, fn) {
  const result = { description: String(description), status: "pass", stage: __stage };
  const started = __clock();
  let p;
  try {
    p = fn();
  } catch (e) {
    __failed(result, e);
    result.ms = __clock() - started;
    __out.tests.push(result);
    return;
  }
  const sync = !(p && typeof p.then === "function");
  if (sync) result.ms = __clock() - started;
  __pending.push(
    Promise.resolve(p).then(
      () => {
        if (!sync) result.ms = __clock() - started;
        __out.tests.push(result);
      },
      (e) => {
        __failed(result, e);
        result.ms = __clock() - started;
        __out.tests.push(result);
      },
    ),
  );
}

// ---------------------------------------------------------------------------
// Bruno's declarative assertions (assert-runtime), evaluated like Bruno's

const __UNARY = ["isEmpty", "isNotEmpty", "isNull", "isUndefined", "isDefined", "isTruthy", "isFalsy", "isJson", "isNumber", "isString", "isBoolean", "isArray"];

function __evaluate(expr) {
  const fn = new Function("res", "req", "bru", "\"use strict\"; return (" + expr + ");");
  return fn(res, req, bru);
}

function __literal(text) {
  if (typeof text !== "string" || text.length === 0) return text;
  const t = text.trim();
  if (t === "true") return true;
  if (t === "false") return false;
  if (t === "null") return null;
  if (t === "undefined") return undefined;
  if (t.length >= 2 && ((t[0] === '"' && t.endsWith('"')) || (t[0] === "'" && t.endsWith("'")))) return t.slice(1, -1);
  if (t !== "" && !isNaN(t)) return Number(t);
  try {
    return new Function("res", "req", "bru", "return `" + t.replace(/\\/g, "\\\\").replace(/`/g, "\\`") + "`;")(res, req, bru);
  } catch (e) {
    return t;
  }
}

function __rhs(op, raw) {
  if (__UNARY.includes(op)) return undefined;
  const value = __interpolate(raw || "");
  if (op === "in" || op === "notIn") {
    let v = value.trim();
    if (v.startsWith("[") && v.endsWith("]")) v = v.slice(1, -1);
    return v.split(",").map((x) => __literal(__interpolate(x.trim())));
  }
  if (op === "between") return value.split(",").slice(0, 2).map((x) => __literal(x.trim()));
  if (op === "matches" || op === "notMatches") {
    let v = value;
    if (v.length >= 2 && v.startsWith("/") && v.endsWith("/")) v = v.slice(1, -1);
    return v;
  }
  return __literal(value);
}

function __check(lhs, op, rhs) {
  const e = expect(lhs);
  switch (op) {
    case "eq": return e.to.equal(rhs);
    case "neq": return e.to.not.equal(rhs);
    case "gt": return e.to.be.greaterThan(rhs);
    case "gte": return e.to.be.greaterThanOrEqual(rhs);
    case "lt": return e.to.be.lessThan(rhs);
    case "lte": return e.to.be.lessThanOrEqual(rhs);
    case "in": return e.to.be.oneOf(rhs);
    case "notIn": return e.to.not.be.oneOf(rhs);
    case "contains": return e.to.include(rhs);
    case "notContains": return e.to.not.include(rhs);
    case "length": return e.to.have.lengthOf(rhs);
    case "matches": return e.to.match(new RegExp(rhs));
    case "notMatches": return e.to.not.match(new RegExp(rhs));
    case "startsWith": return e.to.startWith(rhs);
    case "endsWith": return e.to.endWith(rhs);
    case "between": return e.to.be.within(rhs[0], rhs[1]);
    case "isEmpty": return e.to.be.empty;
    case "isNotEmpty": return e.to.not.be.empty;
    case "isNull": return e.to.be.null;
    case "isUndefined": return e.to.be.undefined;
    case "isDefined": return e.to.not.be.undefined;
    case "isTruthy": return e.to.be.true;
    case "isFalsy": return e.to.be.false;
    case "isJson": return e.to.be.json;
    case "isNumber": return e.to.be.a("number");
    case "isString": return e.to.be.a("string");
    case "isBoolean": return e.to.be.a("boolean");
    case "isArray": return e.to.be.a("array");
    default: return e.to.equal(rhs);
  }
}

// ---------------------------------------------------------------------------
// Timers, base64 and require: what scripts expect from Node and browsers

const __timers = [];
let __timerId = 0;
function setTimeout(fn, ms, ...args) {
  const id = ++__timerId;
  __timers.push({ id, at: Date.now() + (Number(ms) || 0), fn, args });
  return id;
}
function clearTimeout(id) {
  const i = __timers.findIndex((t) => t.id === id);
  if (i >= 0) __timers.splice(i, 1);
}
const setImmediate = (fn, ...args) => setTimeout(fn, 0, ...args);
const clearImmediate = clearTimeout;
// Runs the next timer (waiting for it); false when there is none.
function __tick() {
  if (__timers.length === 0) return false;
  __timers.sort((a, b) => a.at - b.at || a.id - b.id);
  const t = __timers.shift();
  const wait = t.at - Date.now();
  if (wait > 0) __sleep(wait);
  if (typeof t.fn === "function") t.fn(...t.args);
  return true;
}

const __b64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
function btoa(text) {
  const s = String(text);
  let out = "";
  for (let i = 0; i < s.length; i += 3) {
    const a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2);
    if (a > 255 || b > 255 || c > 255) throw new Error("btoa: the string has characters outside of Latin1");
    const n = (a << 16) | ((b || 0) << 8) | (c || 0);
    out += __b64[(n >> 18) & 63] + __b64[(n >> 12) & 63];
    out += i + 1 < s.length ? __b64[(n >> 6) & 63] : "=";
    out += i + 2 < s.length ? __b64[n & 63] : "=";
  }
  return out;
}
function atob(text) {
  const s = String(text).replace(/[\s=]/g, "");
  let out = "";
  let bits = 0;
  let value = 0;
  for (const ch of s) {
    const i = __b64.indexOf(ch === "-" ? "+" : ch === "_" ? "/" : ch);
    if (i < 0) throw new Error("atob: the string is not valid base64");
    value = (value << 6) | i;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out += String.fromCharCode((value >> bits) & 255);
    }
  }
  return out;
}

function require(name) {
  if (name === "chai") return { expect, assert, AssertionError };
  throw new Error("require('" + name + "') is not available: the IDE runs scripts without Node.js (only Bruno's script API, test, expect and assert)");
}

// ---------------------------------------------------------------------------
// Running

const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const __params = ["req", "res", "bru", "test", "expect", "assert", "console", "__dirname", "__filename"];

// Runs scripts in order, each in its own scope (as Bruno does); an error
// stops the ones after it.
async function __scripts(list) {
  for (const s of list || []) {
    if (!s.src || !s.src.trim()) continue;
    try {
      const fn = new AsyncFunction(...__params, s.src);
      await fn(req, res, bru, test, expect, assert, console, s.dir, s.file);
      await Promise.all(__pending.splice(0));
    } catch (e) {
      await Promise.all(__pending.splice(0));
      __out.errors.push({ label: s.label, message: __message(e), line: __line(e) });
      break;
    }
  }
}

async function __run() {
  await new AsyncFunction(...__params, "throw new Error('probe')")().catch((e) => {
    const frame = __frames(e)[0];
    __origin = frame ? { file: frame.file, line: frame.line - 1 } : null;
  });

  // Before the request: its scripts. After it: vars:post-response, the
  // scripts, the assertions and the tests (Bruno's order).
  for (const v of __in.varsRes || []) {
    try {
      __setVar("runtime", v.name, __evaluate(v.expr), true);
    } catch (e) {
      __out.errors.push({ label: "Post-response var " + v.name, message: __message(e), line: null });
    }
  }
  await __scripts(__in.scripts);
  for (const a of __in.asserts || []) {
    const result = { lhs: a.lhs, op: a.op, rhs: a.rhs, status: "pass" };
    const started = __clock();
    try {
      __check(__evaluate(a.lhs), a.op, __rhs(a.op, a.rhs));
    } catch (e) {
      result.status = "fail";
      result.error = __message(e);
    }
    result.ms = __clock() - started;
    __out.asserts.push(result);
  }
  __stage = "tests";
  await __scripts(__in.tests);
}

function __output() {
  if (__out.iterationDataSet) __out.iterationData = __iteration.data;
  __out.req = __reqIn;
  __out.vars = { runtime: __vars.runtime, env: __vars.env };
  return JSON.stringify(__out, (k, v) => (typeof v === "bigint" ? Number(v) : v === undefined ? null : v));
}
