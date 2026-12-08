// Bruno's script API for the IDE (Phase 20, L-29): req, res, bru, test,
// expect (with Chai's plugin API), console, timers. Rust puts the input in
// `__input` (JSON) and the scripts' sources in it; `__run()` runs them in
// order and `__output()` gives back what they did (JSON). Node's side —
// require, Buffer, the built-in modules, fetch and axios — is
// script_node.js, evaluated after this file.
"use strict";

// QuickJS rejects a "-" outside a class under the `v` flag: a pattern with
// `v` but none of its own syntax (class set operations, nested classes,
// \q{}) means the same with `u`. Literals are rewritten before they run
// (script_node.rs); `new RegExp(src, "v")` goes through here.
(function () {
  const Native = RegExp;
  const vSyntax = (src) => {
    let inClass = false;
    for (let i = 0; i < src.length; i++) {
      const c = src[i];
      if (c === "\\") {
        if (inClass && src[i + 1] === "q") return true;
        i++;
      } else if (c === "[") {
        if (inClass) return true;
        inClass = true;
      } else if (c === "]") inClass = false;
      else if (inClass && (c === "-" || c === "&") && src[i + 1] === c) return true;
    }
    return false;
  };
  const fix = (args) => {
    const flags = args[1];
    if (typeof flags !== "string" || !flags.includes("v") || flags.includes("u")) return args;
    const src = args[0] instanceof Native ? args[0].source : String(args[0] === undefined ? "" : args[0]);
    return vSyntax(src) ? args : [args[0], flags.replace("v", "u")];
  };
  globalThis.RegExp = new Proxy(Native, {
    construct: (target, args, newTarget) => Reflect.construct(target, fix(args), newTarget === globalThis.RegExp ? target : newTarget),
    apply: (target, self, args) => Reflect.apply(target, self, fix(args)),
  });
})();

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
  // Environment variables set with `{ persist: true }`.
  persist: [],
};
const __vars = Object.assign(
  { runtime: {}, request: {}, folder: {}, env: {}, collection: {}, global: {}, process: {} },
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
  for (const layer of [__iteration.data, __vars.runtime, __vars.request, __vars.folder, __vars.env, __vars.collection, __vars.global]) {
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

// The flags live in `__flags`, as Chai's (`object` is the subject,
// `message` the custom message), so Chai plugins' `utils.flag` work.
class Assertion {
  constructor(obj, message) {
    Object.defineProperty(this, "__flags", { value: { object: obj, message }, writable: true, configurable: true });
  }

  get _obj() { return this.__flags.object; }
  set _obj(v) { this.__flags.object = v; }
  get _message() { return this.__flags.message; }
  set _message(v) { this.__flags.message = v; }
  get _flags() { return this.__flags; }

  _assert(ok, positive, negative, expected, actual) {
    const negate = !!this.__flags.negate;
    if (negate ? ok : !ok) {
      let m = negate ? negative : positive;
      if (typeof m === "function") m = m();
      m = String(m === undefined ? "" : m)
        .replace(/#\{this\}/g, () => __inspect(this._obj))
        .replace(/#\{exp\}/g, () => __inspect(expected))
        .replace(/#\{act\}/g, () => __inspect(actual === undefined ? this._obj : actual));
      throw new AssertionError(this._message ? this._message + ": " + m : m, { actual: actual === undefined ? this._obj : actual, expected });
    }
    return this;
  }

  // Chai's name for it (plugins call this.assert).
  assert(ok, positive, negative, expected, actual) {
    return this._assert(!!ok, positive, negative, expected, actual);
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
assert.isOk = assert.ok;
assert.isNotOk = (v, m) => expect(v, m).to.not.be.ok;
assert.notOk = assert.isNotOk;
assert.deepStrictEqual = assert.deepEqual;
assert.notDeepEqual = (a, b, m) => expect(a, m).to.not.eql(b);
assert.exists = (v, m) => expect(v, m).to.exist;
assert.notExists = (v, m) => expect(v, m).to.not.exist;
assert.isNotNull = (v, m) => expect(v, m).to.not.be.null;
assert.isNaN = (v, m) => expect(v, m).to.be.NaN;
assert.isNotNaN = (v, m) => expect(v, m).to.not.be.NaN;
assert.isEmpty = (v, m) => expect(v, m).to.be.empty;
assert.isNotEmpty = (v, m) => expect(v, m).to.not.be.empty;
for (const [name, type] of [["Object", "object"], ["Array", "array"], ["String", "string"], ["Number", "number"], ["Boolean", "boolean"], ["Function", "function"]]) {
  assert["is" + name] = (v, m) => expect(v, m).to.be.a(type);
  assert["isNot" + name] = (v, m) => expect(v, m).to.not.be.a(type);
}
assert.typeOf = (v, t, m) => expect(v, m).to.be.a(t);
assert.notTypeOf = (v, t, m) => expect(v, m).to.not.be.a(t);
assert.instanceOf = (v, c, m) => expect(v, m).to.be.instanceOf(c);
assert.notInstanceOf = (v, c, m) => expect(v, m).to.not.be.instanceOf(c);
assert.notInclude = (a, b, m) => expect(a, m).to.not.include(b);
assert.deepInclude = (a, b, m) => expect(a, m).to.deep.include(b);
assert.match = (v, re, m) => expect(v, m).to.match(re);
assert.notMatch = (v, re, m) => expect(v, m).to.not.match(re);
assert.property = (o, p, m) => expect(o, m).to.have.property(p);
assert.notProperty = (o, p, m) => expect(o, m).to.not.have.property(p);
assert.propertyVal = (o, p, v, m) => expect(o, m).to.have.property(p, v);
assert.deepPropertyVal = (o, p, v, m) => expect(o, m).to.have.deep.property(p, v);
assert.nestedProperty = (o, p, m) => expect(o, m).to.have.nested.property(p);
assert.nestedPropertyVal = (o, p, v, m) => expect(o, m).to.have.nested.property(p, v);
assert.lengthOf = (o, n, m) => expect(o, m).to.have.lengthOf(n);
assert.isAbove = (a, b, m) => expect(a, m).to.be.above(b);
assert.isAtLeast = (a, b, m) => expect(a, m).to.be.at.least(b);
assert.isBelow = (a, b, m) => expect(a, m).to.be.below(b);
assert.isAtMost = (a, b, m) => expect(a, m).to.be.at.most(b);
assert.closeTo = (a, b, d, m) => expect(a, m).to.be.closeTo(b, d);
assert.approximately = assert.closeTo;
assert.oneOf = (v, list, m) => expect(v, m).to.be.oneOf(list);
assert.sameMembers = (a, b, m) => expect(a, m).to.have.members(b);
assert.sameDeepMembers = (a, b, m) => expect(a, m).to.have.deep.members(b);
assert.includeMembers = (a, b, m) => expect(a, m).to.include.members(b);
assert.hasAllKeys = (o, k, m) => expect(o, m).to.have.all.keys(k);
assert.hasAnyKeys = (o, k, m) => expect(o, m).to.have.any.keys(k);
assert.containsAllKeys = (o, k, m) => expect(o, m).to.contain.all.keys(k);
assert.throws = (fn, e, m) => expect(fn, m).to.throw(e);
assert.throw = assert.throws;
assert.doesNotThrow = (fn, e, m) => expect(fn, m).to.not.throw(e);
assert.isTrue = assert.isTrue || ((v, m) => expect(v, m).to.be.true);
assert.jsonSchema = (v, schema, m) => expect(v, m).to.have.jsonSchema(schema);

// ---------------------------------------------------------------------------
// Chai's plugin API (chai.use): plugins such as chai-json-schema add
// assertions with Assertion.addMethod/addProperty/addChainableMethod and
// read flags with utils.flag.

const __chaiOwn = (fn) => function (...args) {
  const r = fn.apply(this, args);
  return r === undefined ? this : r;
};
Assertion.addMethod = (name, fn) => {
  Object.defineProperty(Assertion.prototype, name, { value: __chaiOwn(fn), writable: true, configurable: true });
};
Assertion.addProperty = (name, getter) => {
  Object.defineProperty(Assertion.prototype, name, {
    get() { const r = (getter || function () {}).call(this); return r === undefined ? this : r; },
    configurable: true,
  });
};
Assertion.addChainableMethod = (name, method, chaining) => {
  Object.defineProperty(Assertion.prototype, name, {
    get() {
      if (typeof chaining === "function") chaining.call(this);
      const self = this;
      const fn = function (...args) { const r = method.apply(self, args); return r === undefined ? self : r; };
      Object.setPrototypeOf(fn, self);
      return fn;
    },
    configurable: true,
  });
};
Assertion.overwriteMethod = (name, fn) => {
  const desc = Object.getOwnPropertyDescriptor(Assertion.prototype, name);
  const original = desc && typeof desc.value === "function" ? desc.value : desc && desc.get ? function (...args) { const v = desc.get.call(this); return typeof v === "function" ? v(...args) : v; } : function () { return this; };
  const impl = fn(function (...args) { return original.apply(this, args); });
  Object.defineProperty(Assertion.prototype, name, { value: __chaiOwn(impl), writable: true, configurable: true });
};
Assertion.overwriteProperty = (name, fn) => {
  const desc = Object.getOwnPropertyDescriptor(Assertion.prototype, name);
  const original = desc && desc.get ? desc.get : function () {};
  const impl = fn(function () { return original.call(this); });
  Object.defineProperty(Assertion.prototype, name, {
    get() { const r = impl.call(this); return r === undefined ? this : r; },
    configurable: true,
  });
};
Assertion.overwriteChainableMethod = (name, method, chaining) => {
  const desc = Object.getOwnPropertyDescriptor(Assertion.prototype, name);
  const callOld = function (...args) { const v = desc && desc.get ? desc.get.call(this) : undefined; return typeof v === "function" ? v(...args) : this; };
  const chainOld = function () { if (desc && desc.get) desc.get.call(this); };
  Assertion.addChainableMethod(name, method(callOld), chaining ? chaining(chainOld) : chainOld);
};

function __typeDetect(v) {
  if (v === null) return "null";
  if (v === undefined) return "undefined";
  const t = typeof v;
  if (t !== "object" && t !== "function") return t;
  if (t === "function") return "function";
  return Object.prototype.toString.call(v).slice(8, -1);
}

const __chaiUtils = {
  flag(obj, key, value) {
    const flags = obj.__flags || (Object.defineProperty(obj, "__flags", { value: {}, writable: true, configurable: true }), obj.__flags);
    if (arguments.length === 3) {
      flags[key] = value;
      return undefined;
    }
    return flags[key];
  },
  test: (obj, args) => (obj.__flags.negate ? !args[0] : !!args[0]),
  type: __typeDetect,
  inspect: (v) => __inspect(v),
  objDisplay: (v) => __inspect(v),
  getActual: (obj, args) => (args.length > 4 ? args[4] : obj._obj),
  getMessage(obj, args) {
    const negate = obj.__flags.negate;
    let msg = negate ? args[2] : args[1];
    if (typeof msg === "function") msg = msg();
    const flagMsg = obj.__flags.message;
    msg = String(msg || "").replace(/#\{this\}/g, () => __inspect(obj._obj)).replace(/#\{act\}/g, () => __inspect(__chaiUtils.getActual(obj, args))).replace(/#\{exp\}/g, () => __inspect(args[3]));
    return flagMsg ? flagMsg + ": " + msg : msg;
  },
  transferFlags(assertion, object, includeAll) {
    const flags = assertion.__flags || {};
    if (!object.__flags) Object.defineProperty(object, "__flags", { value: {}, writable: true, configurable: true });
    for (const k of Object.keys(flags)) {
      if (includeAll || !["object", "ssfi", "lockSsfi", "message"].includes(k)) object.__flags[k] = flags[k];
    }
  },
  expectTypes(obj, types) {
    const t = __type(obj._obj);
    if (!types.map((x) => x.toLowerCase()).includes(t)) {
      throw new AssertionError("object tested must be " + types.join(" or ") + ", but " + t + " given");
    }
  },
  hasProperty: (obj, name) => obj !== null && obj !== undefined && name in Object(obj),
  getPathInfo: (obj, p) => {
    const value = __query(obj, p);
    return { value, exists: value !== undefined, name: String(p).split(".").pop(), parent: undefined };
  },
  getProperties: (obj) => {
    const out = new Set();
    for (let o = obj; o; o = Object.getPrototypeOf(o)) Object.getOwnPropertyNames(o).forEach((k) => out.add(k));
    return [...out];
  },
  getOwnEnumerableProperties: (obj) => Object.keys(obj).concat(Object.getOwnPropertySymbols(obj).filter((s) => Object.getOwnPropertyDescriptor(obj, s).enumerable)),
  eql: (a, b) => __deepEqual(a, b),
  isProxyEnabled: () => false,
  proxify: (v) => v,
  addMethod: (ctx, name, fn) => (ctx === Assertion.prototype ? Assertion.addMethod(name, fn) : Object.defineProperty(ctx, name, { value: __chaiOwn(fn), writable: true, configurable: true })),
  addProperty: (ctx, name, fn) => Assertion.addProperty(name, fn),
  addChainableMethod: (ctx, name, m, c) => Assertion.addChainableMethod(name, m, c),
  overwriteMethod: (ctx, name, fn) => Assertion.overwriteMethod(name, fn),
  overwriteProperty: (ctx, name, fn) => Assertion.overwriteProperty(name, fn),
  overwriteChainableMethod: (ctx, name, m, c) => Assertion.overwriteChainableMethod(name, m, c),
  compareByInspect: (a, b) => (__inspect(a) < __inspect(b) ? -1 : 1),
  isNaN: Number.isNaN,
  checkError: {
    compatibleInstance: (thrown, e) => e instanceof Error && thrown === e,
    compatibleConstructor: (thrown, c) => (c instanceof Error ? thrown.constructor === c.constructor : thrown instanceof c),
    compatibleMessage: (thrown, m) => { const msg = typeof thrown === "string" ? thrown : thrown.message; return m instanceof RegExp ? m.test(msg) : msg.includes(m); },
    getMessage: (e) => (typeof e === "string" ? e : (e && e.message) || ""),
    getConstructorName: (c) => (c && c.name) || "",
  },
};

const __chaiPlugins = [];
const __chai = {
  expect,
  assert,
  AssertionError,
  Assertion,
  util: __chaiUtils,
  config: { includeStack: false, showDiff: true, truncateThreshold: 40, useProxy: false, proxyExcludedKeys: [] },
  version: "4.3.10",
  use(fn) {
    if (!__chaiPlugins.includes(fn)) {
      __chaiPlugins.push(fn);
      fn(__chai, __chaiUtils);
    }
    return __chai;
  },
  should() {
    if (!Object.prototype.hasOwnProperty("should")) {
      Object.defineProperty(Object.prototype, "should", {
        get() { return new Assertion(this instanceof String || this instanceof Number || this instanceof Boolean ? this.valueOf() : this); },
        set(v) { Object.defineProperty(this, "should", { value: v, enumerable: true, configurable: true, writable: true }); },
        configurable: true,
      });
    }
    return { fail: expect.fail, exist: (v, m) => new Assertion(v, m).to.exist, not: { exist: (v, m) => new Assertion(v, m).to.not.exist } };
  },
};

// ---------------------------------------------------------------------------
// JSON Schema (draft-07): Bruno's `expect(x).to.have.jsonSchema(schema)`,
// with errors shaped like Ajv's.

function __schemaErrors(schema, data) {
  const errors = [];
  const root = schema;
  const fmt = {
    "date-time": /^\d{4}-\d{2}-\d{2}[Tt ]\d{2}:\d{2}:\d{2}(\.\d+)?([Zz]|[+-]\d{2}:?\d{2})$/,
    date: /^\d{4}-\d{2}-\d{2}$/,
    time: /^\d{2}:\d{2}:\d{2}(\.\d+)?([Zz]|[+-]\d{2}:?\d{2})?$/,
    email: /^[^\s@]+@[^\s@]+\.[^\s@]+$/,
    hostname: /^(?=.{1,253}$)[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?)*$/,
    ipv4: /^(25[0-5]|2[0-4]\d|1?\d?\d)(\.(25[0-5]|2[0-4]\d|1?\d?\d)){3}$/,
    ipv6: /^[0-9A-Fa-f:.]*:[0-9A-Fa-f:.]*$/,
    uri: /^[A-Za-z][A-Za-z0-9+.-]*:[^\s]*$/,
    "uri-reference": /^[^\s]*$/,
    uuid: /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/,
    regex: { test: (s) => { try { new RegExp(s); return true; } catch (e) { return false; } } },
  };
  const typeOf = (v) => (v === null ? "null" : Array.isArray(v) ? "array" : Number.isInteger(v) ? "integer" : typeof v);
  const isType = (v, t) => (t === "number" ? typeof v === "number" : t === "integer" ? Number.isInteger(v) : typeOf(v) === t || (t === "object" && typeOf(v) === "object"));
  const ref = (r) => {
    if (r === "#") return root;
    if (!r.startsWith("#/")) throw new Error("can't resolve reference " + r);
    return r.slice(2).split("/").reduce((o, k) => (o === undefined ? o : o[k.replace(/~1/g, "/").replace(/~0/g, "~")]), root);
  };
  const add = (at, schemaPath, keyword, params, message) => errors.push({ instancePath: at, schemaPath, keyword, params, message });
  const check = (s, v, at, sp) => {
    if (s === true || s === undefined) return true;
    if (s === false) { add(at, sp, "false schema", {}, "boolean schema is false"); return false; }
    const before = errors.length;
    if (s.$ref !== undefined) return check(ref(s.$ref), v, at, s.$ref);
    if (s.type !== undefined) {
      const types = [].concat(s.type);
      if (!types.some((t) => isType(v, t))) add(at, sp + "/type", "type", { type: s.type }, "must be " + types.join(","));
    }
    if (s.enum !== undefined && !s.enum.some((e) => __deepEqual(e, v))) add(at, sp + "/enum", "enum", { allowedValues: s.enum }, "must be equal to one of the allowed values");
    if (s.const !== undefined && !__deepEqual(s.const, v)) add(at, sp + "/const", "const", { allowedValue: s.const }, "must be equal to constant");
    if (typeof v === "string") {
      const len = [...v].length;
      if (s.minLength !== undefined && len < s.minLength) add(at, sp + "/minLength", "minLength", { limit: s.minLength }, "must NOT have fewer than " + s.minLength + " characters");
      if (s.maxLength !== undefined && len > s.maxLength) add(at, sp + "/maxLength", "maxLength", { limit: s.maxLength }, "must NOT have more than " + s.maxLength + " characters");
      if (s.pattern !== undefined && !new RegExp(s.pattern, "u").test(v)) add(at, sp + "/pattern", "pattern", { pattern: s.pattern }, "must match pattern \"" + s.pattern + "\"");
      if (s.format !== undefined && fmt[s.format] && !fmt[s.format].test(v)) add(at, sp + "/format", "format", { format: s.format }, "must match format \"" + s.format + "\"");
    }
    if (typeof v === "number") {
      if (s.minimum !== undefined && v < s.minimum) add(at, sp + "/minimum", "minimum", { comparison: ">=", limit: s.minimum }, "must be >= " + s.minimum);
      if (s.maximum !== undefined && v > s.maximum) add(at, sp + "/maximum", "maximum", { comparison: "<=", limit: s.maximum }, "must be <= " + s.maximum);
      if (s.exclusiveMinimum !== undefined && v <= s.exclusiveMinimum) add(at, sp + "/exclusiveMinimum", "exclusiveMinimum", { comparison: ">", limit: s.exclusiveMinimum }, "must be > " + s.exclusiveMinimum);
      if (s.exclusiveMaximum !== undefined && v >= s.exclusiveMaximum) add(at, sp + "/exclusiveMaximum", "exclusiveMaximum", { comparison: "<", limit: s.exclusiveMaximum }, "must be < " + s.exclusiveMaximum);
      if (s.multipleOf !== undefined && Math.abs(v / s.multipleOf - Math.round(v / s.multipleOf)) > 1e-9) add(at, sp + "/multipleOf", "multipleOf", { multipleOf: s.multipleOf }, "must be multiple of " + s.multipleOf);
    }
    if (Array.isArray(v)) {
      if (s.minItems !== undefined && v.length < s.minItems) add(at, sp + "/minItems", "minItems", { limit: s.minItems }, "must NOT have fewer than " + s.minItems + " items");
      if (s.maxItems !== undefined && v.length > s.maxItems) add(at, sp + "/maxItems", "maxItems", { limit: s.maxItems }, "must NOT have more than " + s.maxItems + " items");
      if (s.uniqueItems) {
        for (let i = 0; i < v.length; i++) for (let j = i + 1; j < v.length; j++) {
          if (__deepEqual(v[i], v[j])) { add(at, sp + "/uniqueItems", "uniqueItems", { i: j, j: i }, "must NOT have duplicate items (items ## " + i + " and " + j + " are identical)"); i = v.length; break; }
        }
      }
      if (Array.isArray(s.items)) {
        s.items.forEach((item, i) => { if (i < v.length) check(item, v[i], at + "/" + i, sp + "/items/" + i); });
        if (s.additionalItems !== undefined) for (let i = s.items.length; i < v.length; i++) check(s.additionalItems, v[i], at + "/" + i, sp + "/additionalItems");
      } else if (s.items !== undefined) v.forEach((x, i) => check(s.items, x, at + "/" + i, sp + "/items"));
      if (s.contains !== undefined) {
        const saved = errors.length;
        const any = v.some((x, i) => { const n = errors.length; const ok = check(s.contains, x, at + "/" + i, sp + "/contains"); errors.length = n; return ok; });
        errors.length = saved;
        if (!any) add(at, sp + "/contains", "contains", { minContains: 1 }, "must contain at least 1 valid item(s)");
      }
    }
    if (v !== null && typeof v === "object" && !Array.isArray(v)) {
      const keys = Object.keys(v);
      if (s.minProperties !== undefined && keys.length < s.minProperties) add(at, sp + "/minProperties", "minProperties", { limit: s.minProperties }, "must NOT have fewer than " + s.minProperties + " properties");
      if (s.maxProperties !== undefined && keys.length > s.maxProperties) add(at, sp + "/maxProperties", "maxProperties", { limit: s.maxProperties }, "must NOT have more than " + s.maxProperties + " properties");
      for (const r of s.required || []) if (!__has(v, r)) add(at, sp + "/required", "required", { missingProperty: r }, "must have required property '" + r + "'");
      const props = s.properties || {};
      const patterns = Object.keys(s.patternProperties || {});
      for (const k of keys) {
        const child = at + "/" + k.replace(/~/g, "~0").replace(/\//g, "~1");
        let matched = false;
        if (__has(props, k)) { matched = true; check(props[k], v[k], child, sp + "/properties/" + k); }
        for (const p of patterns) if (new RegExp(p, "u").test(k)) { matched = true; check(s.patternProperties[p], v[k], child, sp + "/patternProperties/" + p); }
        if (!matched && s.additionalProperties !== undefined) {
          if (s.additionalProperties === false) add(at, sp + "/additionalProperties", "additionalProperties", { additionalProperty: k }, "must NOT have additional properties");
          else check(s.additionalProperties, v[k], child, sp + "/additionalProperties");
        }
        if (s.propertyNames !== undefined) check(s.propertyNames, k, child, sp + "/propertyNames");
      }
      for (const [k, dep] of Object.entries(s.dependencies || {})) {
        if (!__has(v, k)) continue;
        if (Array.isArray(dep)) { for (const d of dep) if (!__has(v, d)) add(at, sp + "/dependencies", "dependencies", { property: k, missingProperty: d, depsCount: dep.length, deps: dep.join(", ") }, "must have property " + d + " when property " + k + " is present"); }
        else check(dep, v, at, sp + "/dependencies/" + k);
      }
    }
    const quiet = (sub, path) => { const n = errors.length; const ok = check(sub, v, at, path) && errors.length === n; errors.length = n; return ok; };
    (s.allOf || []).forEach((sub, i) => check(sub, v, at, sp + "/allOf/" + i));
    if (s.anyOf && !s.anyOf.some((sub, i) => quiet(sub, sp + "/anyOf/" + i))) add(at, sp + "/anyOf", "anyOf", {}, "must match a schema in anyOf");
    if (s.oneOf) {
      const passing = s.oneOf.map((sub, i) => quiet(sub, sp + "/oneOf/" + i)).filter(Boolean).length;
      if (passing !== 1) add(at, sp + "/oneOf", "oneOf", { passingSchemas: null }, "must match exactly one schema in oneOf");
    }
    if (s.not !== undefined && quiet(s.not, sp + "/not")) add(at, sp + "/not", "not", {}, "must NOT be valid");
    if (s.if !== undefined) {
      if (quiet(s.if, sp + "/if")) { if (s.then !== undefined) check(s.then, v, at, sp + "/then"); }
      else if (s.else !== undefined) check(s.else, v, at, sp + "/else");
    }
    return errors.length === before;
  };
  check(schema, data, "", "#");
  return errors;
}

const __DRAFT_07 = ["http://json-schema.org/draft-07/schema#", "http://json-schema.org/draft-07/schema"];
Assertion.addMethod("jsonSchema", function (schema) {
  if (schema && schema.$schema && !__DRAFT_07.includes(schema.$schema)) {
    this.assert(
      false,
      "Unsupported JSON Schema version: \"" + schema.$schema + "\". Bruno currently only supports Draft-07 (http://json-schema.org/draft-07/schema#). Please update your schema to be Draft-07 compatible and remove the $schema property.",
      "Unsupported JSON Schema version: \"" + schema.$schema + "\".",
    );
  }
  let errors;
  try {
    errors = __schemaErrors(schema, this._obj);
  } catch (e) {
    this.assert(false, "JSON schema compile error: " + __message(e), "JSON schema compile error: " + __message(e));
  }
  let data;
  try { data = JSON.stringify(this._obj); } catch (e) { data = "[unserializable value]"; }
  this.assert(
    errors.length === 0,
    "expected " + data + " to match JSON schema, validation errors: " + (errors.length ? JSON.stringify(errors) : "none"),
    "expected " + data + " to not match JSON schema",
  );
});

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
  // `{ persist: true }` also writes the value to the environment's file
  // (Bruno 2/3; Bruno 4 writes every change and ignores the option).
  setEnvVar: (key, value, options) => {
    if (!key) throw new Error("Creating a env variable without specifying a name is not allowed.");
    __setVar("env", key, value, true);
    if (options && options.persist && !__out.persist.includes(key)) __out.persist.push(key);
  },
  deleteEnvVar: (key) => { delete __vars.env[key]; (__out.changed = __out.changed || {}).env = true; },
  getAllEnvVars: () => Object.assign({}, __vars.env),
  deleteAllEnvVars: () => { __vars.env = {}; (__out.changed = __out.changed || {}).env = true; },
  getGlobalEnvName: () => __in.globalEnvName || undefined,
  getGlobalEnvVar: (key) => (key === "__name__" ? undefined : __interpolate(__vars.global[key])),
  hasGlobalEnvVar: (key) => key !== "__name__" && __has(__vars.global, key),
  setGlobalEnvVar: (key, value) => {
    if (!key) throw new Error("Creating a env variable without specifying a name is not allowed.");
    if (key === "__name__") return;
    __setVar("global", key, value, true);
  },
  deleteGlobalEnvVar: (key) => { delete __vars.global[key]; (__out.changed = __out.changed || {}).global = true; },
  getAllGlobalEnvVars: () => Object.assign({}, __vars.global),
  deleteAllGlobalEnvVars: () => { __vars.global = {}; (__out.changed = __out.changed || {}).global = true; },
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
  getAllCollectionVars: () => Object.assign({}, __vars.collection),
  getFolderVar: (key) => __interpolate(__vars.folder[key]),
  getRequestVar: (key) => __interpolate(__vars.request[key]),
  // The secret variables of the environment (and the global one): `name`,
  // or `name.key` for a field of a secret holding JSON.
  getSecretVar: (key) => {
    const secrets = __in.secrets || {};
    const name = String(key);
    if (__has(secrets, name)) return secrets[name];
    const dot = name.indexOf(".");
    if (dot > 0 && __has(secrets, name.slice(0, dot))) {
      try {
        return __query(JSON.parse(secrets[name.slice(0, dot)]), name.slice(dot + 1));
      } catch (e) {
        return undefined;
      }
    }
    return undefined;
  },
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
  // A request from the script (axios options) through the IDE's
  // transport; with a callback, `(error, response)` (error.status set).
  sendRequest: async (options, callback) => {
    const config = typeof options === "string" ? { url: options } : Object.assign({}, options);
    if (!callback) return await __ideAxios(config);
    let response;
    try {
      response = await __ideAxios(config);
    } catch (error) {
      if (error && error.response && typeof error.response.status === "number") error.status = error.response.status;
      await callback(error, null);
      return undefined;
    }
    await callback(null, response);
    return response;
  },
  // Runs another request of the collection (its path from the collection's
  // folder, with or without the extension) with its own scripts; what it
  // changes in the variables shows here.
  runRequest: async (requestPath) => {
    let result;
    try {
      result = __ideHost("runRequest", {
        path: String(requestPath),
        vars: { runtime: __vars.runtime, env: __vars.env, global: __vars.global },
      });
    } catch (e) {
      return { message: __message(e) };
    }
    __vars.runtime = result.vars.runtime || {};
    __vars.env = result.vars.env || {};
    __vars.global = result.vars.global || {};
    __out.changed = Object.assign(__out.changed || {}, { runtime: true, env: true, global: true });
    if (result.error) return { message: result.error };
    const r = result.response;
    let data = r.body;
    try { data = JSON.parse(r.body); } catch (e) { /* text */ }
    return { status: r.status, statusText: r.statusText, headers: r.headers, data, duration: r.duration, size: r.size };
  },
  utils: {
    minifyJson: (json) => {
      if (json === null || json === undefined) throw new Error("Failed to minify");
      if (typeof json === "object") return JSON.stringify(json);
      if (typeof json !== "string") throw new TypeError("minifyJson expects a string or object");
      const t = json.trim();
      if (t === "") return t;
      try { return JSON.stringify(JSON.parse(t)); } catch (e) { throw new Error("Failed to minify: " + __message(e)); }
    },
    minifyXml: (xml) => {
      if (xml === null || xml === undefined) throw new Error("Failed to minify");
      if (typeof xml !== "string") throw new TypeError("minifyXml expects a string");
      return xml.replace(/>\s+</g, "><").trim();
    },
  },
};

// bru.cookies: the cookies the request sends (read from the jar each
// time), and jar() for any URL. Every write returns a promise, or calls
// the callback.
function __cookieUrl() {
  const url = __interpolate(req.getUrl() || "");
  return /^https?:\/\//i.test(url) ? url : "";
}
function __cookies(op, arg) {
  return __ideHost("cookies", Object.assign({ op }, arg));
}
function __cb(work, callback) {
  let result;
  let error = null;
  try { result = work(); } catch (e) { error = e; }
  if (typeof callback === "function") {
    callback(error === null ? null : error, result);
    return undefined;
  }
  return error === null ? Promise.resolve(result) : Promise.reject(error);
}
function __cookieJar() {
  const url = (u) => __interpolate(String(u || ""));
  return {
    getCookie: (u, name, cb) => __cb(() => __cookies("list", { url: url(u) }).find((c) => c.key === name) || null, cb),
    getCookies: (u, cb) => __cb(() => __cookies("list", { url: url(u) }), cb),
    setCookie: (u, nameOrCookie, value, cb) => {
      if (typeof value === "function") { cb = value; value = undefined; }
      const cookie = typeof nameOrCookie === "object" && nameOrCookie !== null ? nameOrCookie : { key: String(nameOrCookie), value: String(value) };
      return __cb(() => {
        if (!cookie.key) throw new Error("cookieObj must have a key");
        __cookies("set", { url: url(u), cookie });
      }, cb);
    },
    setCookies: (u, list, cb) => __cb(() => { for (const cookie of list || []) __cookies("set", { url: url(u), cookie }); }, cb),
    hasCookie: (u, name, cb) => __cb(() => __cookies("list", { url: url(u) }).some((c) => c.key === name), cb),
    deleteCookie: (u, name, cb) => __cb(() => { __cookies("delete", { url: url(u), name: String(name) }); }, cb),
    deleteCookies: (u, cb) => __cb(() => { __cookies("deleteAll", { url: url(u) }); }, cb),
    clear: (cb) => __cb(() => { __cookies("clear", {}); }, cb),
  };
}
bru.cookies = {
  all: () => (__cookieUrl() ? __cookies("list", { url: __cookieUrl() }) : []),
  get: (name) => { const c = bru.cookies.one(name); return c ? c.value : undefined; },
  one: (name) => bru.cookies.all().find((c) => c.key === name),
  idx: (i) => bru.cookies.all()[i],
  count: () => bru.cookies.all().length,
  has: (name, value) => bru.cookies.all().some((c) => c.key === name && (value === undefined || c.value === value)),
  find: (fn, self) => bru.cookies.all().find(fn, self),
  filter: (fn, self) => bru.cookies.all().filter(fn, self),
  indexOf: (item) => bru.cookies.all().findIndex((c) => (typeof item === "string" ? c.key === item : __deepEqual(c, item))),
  each: (fn, self) => bru.cookies.all().forEach(fn, self),
  map: (fn, self) => bru.cookies.all().map(fn, self),
  reduce: (fn, initial, self) => bru.cookies.all().reduce((acc, c, i) => fn.call(self, acc, c, i), initial),
  toObject: () => Object.fromEntries(bru.cookies.all().map((c) => [c.key, c.value])),
  toString: () => bru.cookies.all().map((c) => c.key + "=" + c.value).join("; "),
  toJSON: () => bru.cookies.all(),
  upsert: (cookie, cb) => {
    if (!cookie || typeof cookie !== "object") return __cb(() => { throw new Error("cookieObj must be a non-null object"); }, cb);
    const url = __cookieUrl();
    return __cb(() => { if (url) __cookies("set", { url, cookie }); }, cb);
  },
  add: (cookie, cb) => bru.cookies.upsert(cookie, cb),
  append: (cookie, cb) => bru.cookies.upsert(cookie, cb),
  remove: (name, cb) => { const url = __cookieUrl(); return __cb(() => { if (url && name) __cookies("delete", { url, name: String(name) }); }, cb); },
  delete: (name, cb) => bru.cookies.remove(name, cb),
  clear: (cb) => { const url = __cookieUrl(); return __cb(() => { if (url) __cookies("deleteAll", { url }); }, cb); },
  jar: () => __cookieJar(),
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
// Timers and base64: what scripts expect from Node and browsers. The
// timers run when the scripts wait (script.rs calls __tick); after the
// last script, the pending timeouts still run (not intervals, nor
// unref'd timers), within the phase's time.

const __timers = [];
let __timerId = 0;
// Node's Timeout: a number where one is expected (clearTimeout(id)).
class __Timeout {
  constructor(id) { this._id = id; }
  ref() { const t = __timers.find((x) => x.id === this._id); if (t) t.unref = false; return this; }
  unref() { const t = __timers.find((x) => x.id === this._id); if (t) t.unref = true; return this; }
  hasRef() { const t = __timers.find((x) => x.id === this._id); return !!t && !t.unref; }
  refresh() { const t = __timers.find((x) => x.id === this._id); if (t) t.at = Date.now() + t.ms; return this; }
  close() { clearTimeout(this); return this; }
  [Symbol.toPrimitive]() { return this._id; }
}
function __schedule(fn, ms, args, interval) {
  const id = ++__timerId;
  const wait = Math.max(0, Number(ms) || 0);
  __timers.push({ id, at: Date.now() + wait, ms: wait, fn, args, interval, unref: false });
  return new __Timeout(id);
}
function setTimeout(fn, ms, ...args) {
  return __schedule(fn, ms, args, false);
}
function setInterval(fn, ms, ...args) {
  return __schedule(fn, Math.max(1, Number(ms) || 0), args, true);
}
function clearTimeout(timer) {
  const id = timer instanceof __Timeout ? timer._id : Number(timer);
  const i = __timers.findIndex((t) => t.id === id);
  if (i >= 0) __timers.splice(i, 1);
}
const clearInterval = clearTimeout;
const setImmediate = (fn, ...args) => setTimeout(fn, 0, ...args);
const clearImmediate = clearTimeout;
// Runs the next timer (waiting for it); false when there is none. `last`:
// the scripts are done, only timeouts that keep Node alive still run.
function __tick(last) {
  const due = last ? __timers.filter((t) => !t.interval && !t.unref) : __timers;
  if (due.length === 0) return false;
  due.sort((a, b) => a.at - b.at || a.id - b.id);
  const t = due[0];
  __timers.splice(__timers.indexOf(t), 1);
  const wait = t.at - Date.now();
  if (wait > 0) __sleep(wait);
  if (t.interval) {
    t.at = Date.now() + t.ms;
    __timers.push(t);
  }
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
  __out.vars = { runtime: __vars.runtime, env: __vars.env, global: __vars.global };
  return JSON.stringify(__out, (k, v) => (typeof v === "bigint" ? Number(v) : v === undefined ? null : v));
}
