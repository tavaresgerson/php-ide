// Node for Bruno's scripts in QuickJS (L-29, D15 a): `require` with
// Node's module resolution (script_node.rs) over CommonJS, JSON and ES
// modules, and shims of the built-in modules npm packages use — Buffer,
// path, url, querystring, util, events, crypto (hashes, HMAC and random
// bytes in Rust), fs (kept to the collection's folder), stream,
// string_decoder, process, timers, assert, os — plus fetch and axios on
// the IDE's own transport. Runs after script_prelude.js; `__native` holds
// what Rust provides and is taken off the global object here.
"use strict";

(function (native) {
  const G = globalThis;
  const define = (name, value) =>
    Object.defineProperty(G, name, { value, writable: true, configurable: true, enumerable: false });

  // -------------------------------------------------------------------------
  // Bytes: Latin-1 strings cross into Rust, Uint8Arrays come back.

  function toBinary(u8) {
    let out = "";
    for (let i = 0; i < u8.length; i += 8192) {
      out += String.fromCharCode.apply(null, u8.subarray(i, i + 8192));
    }
    return out;
  }
  function fromBinary(s) {
    const out = new Uint8Array(s.length);
    for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i) & 255;
    return out;
  }
  function utf8Encode(s) {
    return native.utf8Bytes(String(s));
  }
  function utf8Decode(u8) {
    return native.utf8(toBinary(u8));
  }

  const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const B64URL = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
  function b64Encode(u8, url) {
    const alphabet = url ? B64URL : B64;
    let out = "";
    let i = 0;
    for (; i + 2 < u8.length; i += 3) {
      const n = (u8[i] << 16) | (u8[i + 1] << 8) | u8[i + 2];
      out += alphabet[(n >> 18) & 63] + alphabet[(n >> 12) & 63] + alphabet[(n >> 6) & 63] + alphabet[n & 63];
    }
    const rest = u8.length - i;
    if (rest === 1) {
      const n = u8[i] << 16;
      out += alphabet[(n >> 18) & 63] + alphabet[(n >> 12) & 63] + (url ? "" : "==");
    } else if (rest === 2) {
      const n = (u8[i] << 16) | (u8[i + 1] << 8);
      out += alphabet[(n >> 18) & 63] + alphabet[(n >> 12) & 63] + alphabet[(n >> 6) & 63] + (url ? "" : "=");
    }
    return out;
  }
  function b64Decode(s) {
    const clean = String(s).replace(/[^A-Za-z0-9+/\-_]/g, "");
    const out = [];
    let bits = 0;
    let value = 0;
    for (let i = 0; i < clean.length; i++) {
      const c = clean[i];
      const v = c === "-" ? 62 : c === "_" ? 63 : B64.indexOf(c);
      value = (value << 6) | v;
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        out.push((value >> bits) & 255);
      }
    }
    return Uint8Array.from(out);
  }
  function hexDecode(s) {
    const str = String(s);
    const n = Math.floor(str.length / 2);
    const out = new Uint8Array(n);
    let i = 0;
    for (; i < n; i++) {
      const byte = parseInt(str.substr(i * 2, 2), 16);
      if (Number.isNaN(byte)) break;
      out[i] = byte;
    }
    return out.subarray(0, i);
  }
  function hexEncode(u8) {
    let out = "";
    for (let i = 0; i < u8.length; i++) out += (u8[i] < 16 ? "0" : "") + u8[i].toString(16);
    return out;
  }

  // -------------------------------------------------------------------------
  // Buffer

  const ENCODINGS = ["utf8", "utf-8", "hex", "base64", "base64url", "ascii", "latin1", "binary", "ucs2", "ucs-2", "utf16le", "utf-16le"];
  function normEnc(enc) {
    const e = String(enc || "utf8").toLowerCase();
    if (e === "utf-8") return "utf8";
    if (e === "binary") return "latin1";
    if (e === "ucs2" || e === "ucs-2" || e === "utf-16le") return "utf16le";
    if (!ENCODINGS.includes(e)) {
      const err = new TypeError("Unknown encoding: " + enc);
      err.code = "ERR_UNKNOWN_ENCODING";
      throw err;
    }
    return e;
  }
  function encode(string, enc) {
    switch (normEnc(enc)) {
      case "utf8": return utf8Encode(string);
      case "hex": return hexDecode(string);
      case "base64":
      case "base64url": return b64Decode(string);
      case "ascii":
      case "latin1": return fromBinary(String(string));
      case "utf16le": {
        const s = String(string);
        const out = new Uint8Array(s.length * 2);
        for (let i = 0; i < s.length; i++) {
          const c = s.charCodeAt(i);
          out[i * 2] = c & 255;
          out[i * 2 + 1] = c >> 8;
        }
        return out;
      }
    }
  }
  function decode(u8, enc) {
    switch (normEnc(enc)) {
      case "utf8": return utf8Decode(u8);
      case "hex": return hexEncode(u8);
      case "base64": return b64Encode(u8, false);
      case "base64url": return b64Encode(u8, true);
      case "ascii": {
        let s = "";
        for (let i = 0; i < u8.length; i++) s += String.fromCharCode(u8[i] & 127);
        return s;
      }
      case "latin1": return toBinary(u8);
      case "utf16le": {
        let s = "";
        for (let i = 0; i + 1 < u8.length; i += 2) s += String.fromCharCode(u8[i] | (u8[i + 1] << 8));
        return s;
      }
    }
  }

  class Buffer extends Uint8Array {
    static from(value, encOrOffset, length) {
      if (typeof value === "string") {
        const bytes = encode(value, encOrOffset);
        return new Buffer(bytes.buffer, bytes.byteOffset, bytes.length);
      }
      if (value instanceof ArrayBuffer || (typeof SharedArrayBuffer !== "undefined" && value instanceof SharedArrayBuffer)) {
        const offset = encOrOffset >>> 0;
        const len = length === undefined ? value.byteLength - offset : length >>> 0;
        return new Buffer(value, offset, len);
      }
      if (ArrayBuffer.isView(value)) {
        const copy = new Buffer(value.byteLength);
        copy.set(new Uint8Array(value.buffer, value.byteOffset, value.byteLength));
        return copy;
      }
      if (value && value.type === "Buffer" && Array.isArray(value.data)) return Buffer.from(value.data);
      if (value && typeof value.length === "number") {
        const out = new Buffer(value.length);
        for (let i = 0; i < value.length; i++) out[i] = value[i] & 255;
        return out;
      }
      if (value && typeof value.valueOf === "function" && value.valueOf() !== value) {
        return Buffer.from(value.valueOf(), encOrOffset, length);
      }
      throw new TypeError("The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object.");
    }
    static alloc(size, fill, enc) {
      const b = new Buffer(size);
      if (fill !== undefined && fill !== 0) b.fill(fill, 0, b.length, enc);
      return b;
    }
    static allocUnsafe(size) { return new Buffer(size); }
    static allocUnsafeSlow(size) { return new Buffer(size); }
    static isBuffer(b) { return b instanceof Buffer; }
    static isEncoding(enc) { return typeof enc === "string" && ENCODINGS.includes(enc.toLowerCase()); }
    static byteLength(value, enc) {
      if (typeof value !== "string") return value.byteLength;
      return encode(value, enc).length;
    }
    static concat(list, total) {
      if (total === undefined) total = list.reduce((n, b) => n + b.length, 0);
      const out = Buffer.alloc(total);
      let at = 0;
      for (const b of list) {
        if (at >= total) break;
        const part = b.length > total - at ? b.subarray(0, total - at) : b;
        out.set(part, at);
        at += part.length;
      }
      return out;
    }
    static compare(a, b) { return a.compare(b); }
    get parent() { return this.buffer; }
    get offset() { return this.byteOffset; }
    toString(enc, start, end) {
      start = start === undefined ? 0 : Math.max(0, start | 0);
      end = end === undefined ? this.length : Math.min(this.length, end | 0);
      if (end <= start) return "";
      return decode(this.subarray(start, end), enc);
    }
    toJSON() { return { type: "Buffer", data: Array.from(this) }; }
    equals(other) { return this.compare(other) === 0; }
    compare(target, tStart = 0, tEnd = target.length, sStart = 0, sEnd = this.length) {
      const a = this.subarray(sStart, sEnd);
      const b = target.subarray(tStart, tEnd);
      const n = Math.min(a.length, b.length);
      for (let i = 0; i < n; i++) if (a[i] !== b[i]) return a[i] < b[i] ? -1 : 1;
      return a.length === b.length ? 0 : a.length < b.length ? -1 : 1;
    }
    subarray(start, end) {
      const s = super.subarray(start, end);
      return new Buffer(s.buffer, s.byteOffset, s.length);
    }
    slice(start, end) { return this.subarray(start, end); }
    copy(target, tStart = 0, sStart = 0, sEnd = this.length) {
      const part = this.subarray(sStart, Math.min(sEnd, sStart + (target.length - tStart)));
      target.set(part, tStart);
      return part.length;
    }
    write(string, offset, length, enc) {
      if (typeof offset === "string") { enc = offset; offset = 0; length = undefined; }
      else if (typeof length === "string") { enc = length; length = undefined; }
      offset = offset >>> 0;
      const bytes = encode(string, enc);
      const n = Math.min(bytes.length, this.length - offset, length === undefined ? Infinity : length);
      this.set(bytes.subarray(0, n), offset);
      return n;
    }
    fill(value, start = 0, end = this.length, enc) {
      if (typeof start === "string") { enc = start; start = 0; end = this.length; }
      if (typeof value === "number") return super.fill(value & 255, start, end);
      const bytes = typeof value === "string" ? encode(value, enc) : Buffer.from(value);
      if (bytes.length === 0) return super.fill(0, start, end);
      for (let i = start, j = 0; i < end; i++, j = (j + 1) % bytes.length) this[i] = bytes[j];
      return this;
    }
    indexOf(value, from = 0, enc) {
      if (typeof value === "number") return super.indexOf(value & 255, from);
      const needle = typeof value === "string" ? encode(value, enc) : value;
      if (from < 0) from = Math.max(0, this.length + from);
      outer: for (let i = from; i <= this.length - needle.length; i++) {
        for (let j = 0; j < needle.length; j++) if (this[i + j] !== needle[j]) continue outer;
        return i;
      }
      return -1;
    }
    lastIndexOf(value, from, enc) {
      const needle = typeof value === "number" ? [value & 255] : typeof value === "string" ? encode(value, enc) : value;
      let i = from === undefined ? this.length - needle.length : Math.min(from, this.length - needle.length);
      outer: for (; i >= 0; i--) {
        for (let j = 0; j < needle.length; j++) if (this[i + j] !== needle[j]) continue outer;
        return i;
      }
      return -1;
    }
    includes(value, from, enc) { return this.indexOf(value, from, enc) !== -1; }
    toLocaleString(enc, s, e) { return this.toString(enc, s, e); }
    inspect() { return "<Buffer " + hexEncode(this.subarray(0, 50)).replace(/(..)(?!$)/g, "$1 ") + (this.length > 50 ? " ... " : "") + ">"; }
    swap16() { for (let i = 0; i + 1 < this.length; i += 2) { const t = this[i]; this[i] = this[i + 1]; this[i + 1] = t; } return this; }
    swap32() { for (let i = 0; i + 3 < this.length; i += 4) { this.subarray(i, i + 4).reverse(); } return this; }
  }
  // Reads and writes of numbers, through a DataView.
  const view = (b) => new DataView(b.buffer, b.byteOffset, b.byteLength);
  const numbers = [
    ["UInt8", "Uint8", 1], ["Int8", "Int8", 1],
    ["UInt16", "Uint16", 2], ["Int16", "Int16", 2],
    ["UInt32", "Uint32", 4], ["Int32", "Int32", 4],
    ["Float", "Float32", 4], ["Double", "Float64", 8],
    ["BigUInt64", "BigUint64", 8], ["BigInt64", "BigInt64", 8],
  ];
  for (const [name, dv, size] of numbers) {
    const ends = size === 1 ? [""] : ["LE", "BE"];
    for (const end of ends) {
      const little = end === "LE";
      const check = (b, offset) => {
        if (offset + size > b.length || offset < 0) {
          const e = new RangeError("The value of \"offset\" is out of range. It must be >= 0 and <= " + (b.length - size) + ". Received " + offset);
          e.code = "ERR_OUT_OF_RANGE";
          throw e;
        }
      };
      Buffer.prototype["read" + name + end] = function (offset = 0) {
        check(this, offset);
        return view(this)["get" + dv](offset, little);
      };
      Buffer.prototype["write" + name + end] = function (value, offset = 0) {
        check(this, offset);
        view(this)["set" + dv](offset, value, little);
        return offset + size;
      };
      if (name.startsWith("UInt")) {
        Buffer.prototype["readUint" + name.slice(4) + end] = Buffer.prototype["read" + name + end];
        Buffer.prototype["writeUint" + name.slice(4) + end] = Buffer.prototype["write" + name + end];
      }
    }
  }
  for (const [kind, signed] of [["UInt", false], ["Int", true]]) {
    for (const end of ["LE", "BE"]) {
      Buffer.prototype["read" + kind + end] = function (offset, length) {
        let v = 0;
        for (let i = 0; i < length; i++) {
          const byte = this[offset + (end === "LE" ? i : length - 1 - i)];
          v += byte * Math.pow(2, 8 * i);
        }
        if (signed && v >= Math.pow(2, 8 * length - 1)) v -= Math.pow(2, 8 * length);
        return v;
      };
      Buffer.prototype["write" + kind + end] = function (value, offset, length) {
        let v = value < 0 ? value + Math.pow(2, 8 * length) : value;
        for (let i = 0; i < length; i++) {
          this[offset + (end === "LE" ? i : length - 1 - i)] = v & 255;
          v = Math.floor(v / 256);
        }
        return offset + length;
      };
    }
  }
  Buffer.poolSize = 8192;
  const kMaxLength = 0x7fffffff;
  define("Buffer", Buffer);

  // Text encoding.
  class TextEncoder {
    get encoding() { return "utf-8"; }
    encode(s = "") { return utf8Encode(s); }
    encodeInto(s, dest) {
      const bytes = utf8Encode(s);
      const n = Math.min(bytes.length, dest.length);
      dest.set(bytes.subarray(0, n));
      return { read: s.length, written: n };
    }
  }
  class TextDecoder {
    constructor(label = "utf-8", options = {}) {
      this.encoding = String(label).toLowerCase();
      this.fatal = !!options.fatal;
      this.ignoreBOM = !!options.ignoreBOM;
    }
    decode(input) {
      if (input === undefined) return "";
      const u8 = input instanceof Uint8Array ? input : ArrayBuffer.isView(input) ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength) : new Uint8Array(input);
      const enc = this.encoding === "utf-8" || this.encoding === "utf8" ? "utf8" : this.encoding === "utf-16le" ? "utf16le" : this.encoding === "latin1" || this.encoding === "iso-8859-1" || this.encoding === "ascii" ? "latin1" : "utf8";
      let s = decode(u8, enc);
      if (!this.ignoreBOM && s.charCodeAt(0) === 0xfeff) s = s.slice(1);
      return s;
    }
  }
  define("TextEncoder", TextEncoder);
  define("TextDecoder", TextDecoder);

  // -------------------------------------------------------------------------
  // events

  // A constructor function (not a class): packages call
  // `EventEmitter.call(this)` from their own constructors.
  function EventEmitter(opts) {
    EventEmitter.init.call(this, opts);
  }
  EventEmitter.init = function () {
    if (!this._events || this._events === Object.getPrototypeOf(this)._events) {
      this._events = Object.create(null);
      this._eventsCount = 0;
    }
    this._maxListeners = this._maxListeners || undefined;
  };
  Object.assign(EventEmitter.prototype, {
    _events: undefined,
    _maxListeners: undefined,
    _list(name) {
      if (!this._events) EventEmitter.init.call(this);
      return this._events[name] || (this._events[name] = []);
    },
    on(name, fn) {
      if (this._events && this._events.newListener && name !== "newListener") this.emit("newListener", name, fn.listener || fn);
      this._list(name).push(fn);
      return this;
    },
    addListener(name, fn) { return this.on(name, fn); },
    prependListener(name, fn) { this._list(name).unshift(fn); return this; },
    once(name, fn) {
      const self = this;
      function wrapper(...args) {
        self.removeListener(name, wrapper);
        return fn.apply(this, args);
      }
      wrapper.listener = fn;
      return this.on(name, wrapper);
    },
    prependOnceListener(name, fn) {
      const self = this;
      function wrapper(...args) { self.removeListener(name, wrapper); return fn.apply(this, args); }
      wrapper.listener = fn;
      return this.prependListener(name, wrapper);
    },
    off(name, fn) { return this.removeListener(name, fn); },
    removeListener(name, fn) {
      const list = this._events && this._events[name];
      if (!list) return this;
      const i = list.findIndex((l) => l === fn || l.listener === fn);
      if (i >= 0) {
        list.splice(i, 1);
        if (this._events.removeListener) this.emit("removeListener", name, fn);
      }
      if (list.length === 0) delete this._events[name];
      return this;
    },
    removeAllListeners(name) {
      if (!this._events) return this;
      if (name === undefined) this._events = Object.create(null);
      else delete this._events[name];
      return this;
    },
    emit(name, ...args) {
      const list = this._events && this._events[name];
      if (!list || list.length === 0) {
        if (name === "error") {
          const e = args[0] instanceof Error ? args[0] : new Error("Unhandled error. (" + args[0] + ")");
          throw e;
        }
        return false;
      }
      for (const fn of list.slice()) fn.apply(this, args);
      return true;
    },
    listeners(name) { return ((this._events && this._events[name]) || []).map((l) => l.listener || l); },
    rawListeners(name) { return ((this._events && this._events[name]) || []).slice(); },
    listenerCount(name) { return ((this._events && this._events[name]) || []).length; },
    eventNames() { return this._events ? Reflect.ownKeys(this._events) : []; },
    setMaxListeners(n) { this._maxListeners = n; return this; },
    getMaxListeners() { return this._maxListeners === undefined ? EventEmitter.defaultMaxListeners : this._maxListeners; },
  });
  EventEmitter.defaultMaxListeners = 10;
  EventEmitter.EventEmitter = EventEmitter;
  EventEmitter.once = (emitter, name) =>
    new Promise((resolve, reject) => {
      emitter.once(name, (...args) => resolve(args));
      if (name !== "error") emitter.once("error", reject);
    });
  EventEmitter.listenerCount = (emitter, name) => emitter.listenerCount(name);
  EventEmitter.captureRejections = false;
  EventEmitter.errorMonitor = Symbol("events.errorMonitor");

  // -------------------------------------------------------------------------
  // util

  function inspect(value, opts) {
    const options = typeof opts === "object" && opts !== null ? opts : {};
    const maxDepth = options.depth === undefined ? 2 : options.depth === null ? Infinity : options.depth;
    const seen = [];
    const fmt = (v, depth, top) => {
      if (typeof v === "string") return top ? "'" + v + "'" : "'" + v.replace(/'/g, "\\'") + "'";
      if (v === undefined) return "undefined";
      if (v === null) return "null";
      if (typeof v === "number") return Object.is(v, -0) ? "-0" : String(v);
      if (typeof v === "bigint") return v + "n";
      if (typeof v === "boolean") return String(v);
      if (typeof v === "symbol") return v.toString();
      if (typeof v === "function") return "[" + (v.toString().startsWith("class") ? "class" : "Function") + (v.name ? ": " + v.name : " (anonymous)") + "]";
      if (v instanceof Date) return Number.isNaN(v.getTime()) ? "Invalid Date" : v.toISOString();
      if (v instanceof RegExp) return String(v);
      if (v instanceof Error) return v.stack ? String(v.stack).split("\n")[0] === v.name + ": " + v.message ? v.stack : v.name + ": " + v.message + "\n" + v.stack : v.name + ": " + v.message;
      if (seen.includes(v)) return "[Circular *1]";
      if (v instanceof Buffer) return v.inspect();
      if (typeof v.inspect === "function" && v.inspect !== inspect && !(v instanceof Uint8Array)) {
        try { const r = v.inspect(depth, options); if (typeof r === "string") return r; } catch (e) { /* fall through */ }
      }
      if (depth > maxDepth) return Array.isArray(v) ? "[Array]" : "[Object]";
      seen.push(v);
      try {
        if (Array.isArray(v) || ArrayBuffer.isView(v)) {
          const items = Array.from(v.length > 100 ? Array.prototype.slice.call(v, 0, 100) : v, (x) => fmt(x, depth + 1));
          if (v.length > 100) items.push("... " + (v.length - 100) + " more items");
          const prefix = Array.isArray(v) ? "" : v.constructor.name + "(" + v.length + ") ";
          return prefix + (items.length ? "[ " + items.join(", ") + " ]" : "[]");
        }
        if (v instanceof Map) return "Map(" + v.size + ") {" + (v.size ? " " + [...v].map(([k, x]) => fmt(k, depth + 1) + " => " + fmt(x, depth + 1)).join(", ") + " " : "") + "}";
        if (v instanceof Set) return "Set(" + v.size + ") {" + (v.size ? " " + [...v].map((x) => fmt(x, depth + 1)).join(", ") + " " : "") + "}";
        if (typeof Promise !== "undefined" && v instanceof Promise) return "Promise { <pending> }";
        const keys = Object.keys(v);
        const ctor = Object.getPrototypeOf(v) === null ? "[Object: null prototype] " : v.constructor && v.constructor.name && v.constructor.name !== "Object" ? v.constructor.name + " " : "";
        if (keys.length === 0) return ctor + "{}";
        const parts = keys.map((k) => (/^[A-Za-z_$][\w$]*$/.test(k) ? k : "'" + k + "'") + ": " + fmt(v[k], depth + 1));
        return ctor + "{ " + parts.join(", ") + " }";
      } finally {
        seen.pop();
      }
    };
    return fmt(value, 0, false);
  }
  inspect.custom = Symbol.for("nodejs.util.inspect.custom");
  inspect.defaultOptions = { depth: 2 };

  function format(f, ...args) {
    if (typeof f !== "string") return [f, ...args].map((a) => (typeof a === "string" ? a : inspect(a))).join(" ");
    let i = 0;
    let out = f.replace(/%([sdifjoOc%])/g, (m, c) => {
      if (c === "%") return "%";
      if (i >= args.length) return m;
      const a = args[i++];
      switch (c) {
        case "s": return typeof a === "string" ? a : typeof a === "object" && a !== null ? inspect(a, { depth: 0 }) : String(a);
        case "d":
        case "i": return typeof a === "object" ? "NaN" : String(c === "i" ? parseInt(a) : Number(a));
        case "f": return String(parseFloat(a));
        case "j": try { return JSON.stringify(a); } catch (e) { return "[Circular]"; }
        case "o":
        case "O": return inspect(a);
        case "c": return "";
      }
      return m;
    });
    for (; i < args.length; i++) out += " " + (typeof args[i] === "string" ? args[i] : inspect(args[i]));
    return out;
  }

  const kCustomPromisify = Symbol.for("nodejs.util.promisify.custom");
  function promisify(fn) {
    if (typeof fn !== "function") throw new TypeError("The \"original\" argument must be of type function");
    if (fn[kCustomPromisify]) return fn[kCustomPromisify];
    const out = function (...args) {
      return new Promise((resolve, reject) => {
        fn.call(this, ...args, (err, ...values) => (err ? reject(err) : resolve(values.length > 1 ? values : values[0])));
      });
    };
    Object.setPrototypeOf(out, Object.getPrototypeOf(fn));
    return Object.defineProperties(out, Object.getOwnPropertyDescriptors(fn));
  }
  promisify.custom = kCustomPromisify;

  const types = {
    isDate: (v) => v instanceof Date,
    isRegExp: (v) => v instanceof RegExp,
    isMap: (v) => v instanceof Map,
    isSet: (v) => v instanceof Set,
    isPromise: (v) => v instanceof Promise,
    isTypedArray: (v) => ArrayBuffer.isView(v) && !(v instanceof DataView),
    isUint8Array: (v) => v instanceof Uint8Array,
    isArrayBuffer: (v) => v instanceof ArrayBuffer,
    isAnyArrayBuffer: (v) => v instanceof ArrayBuffer,
    isArrayBufferView: (v) => ArrayBuffer.isView(v),
    isDataView: (v) => v instanceof DataView,
    isNativeError: (v) => v instanceof Error,
    isAsyncFunction: (v) => typeof v === "function" && v.constructor && v.constructor.name === "AsyncFunction",
    isGeneratorFunction: (v) => typeof v === "function" && /^(async )?function\s*\*/.test(Function.prototype.toString.call(v)),
    isBoxedPrimitive: (v) => v instanceof Number || v instanceof String || v instanceof Boolean,
    isProxy: () => false,
    isWeakMap: (v) => v instanceof WeakMap,
    isWeakSet: (v) => v instanceof WeakSet,
    isKeyObject: (v) => v instanceof KeyObject,
  };

  const util = {
    format,
    formatWithOptions: (o, ...args) => format(...args),
    inspect,
    promisify,
    callbackify: (fn) => function (...args) {
      const cb = args.pop();
      fn.apply(this, args).then((v) => cb(null, v), (e) => cb(e));
    },
    inherits(ctor, superCtor) {
      Object.defineProperty(ctor, "super_", { value: superCtor, writable: true, configurable: true });
      Object.setPrototypeOf(ctor.prototype, superCtor.prototype);
    },
    deprecate: (fn) => fn,
    debuglog: () => Object.assign(() => {}, { enabled: false }),
    debug: () => () => {},
    isDeepStrictEqual: (a, b) => deepEqual(a, b, true),
    types,
    isArray: Array.isArray,
    isBoolean: (v) => typeof v === "boolean",
    isNull: (v) => v === null,
    isNullOrUndefined: (v) => v === null || v === undefined,
    isNumber: (v) => typeof v === "number",
    isString: (v) => typeof v === "string",
    isSymbol: (v) => typeof v === "symbol",
    isUndefined: (v) => v === undefined,
    isRegExp: types.isRegExp,
    isObject: (v) => v !== null && typeof v === "object",
    isDate: types.isDate,
    isError: (v) => v instanceof Error,
    isFunction: (v) => typeof v === "function",
    isPrimitive: (v) => v === null || (typeof v !== "object" && typeof v !== "function"),
    isBuffer: (v) => v instanceof Buffer,
    TextEncoder,
    TextDecoder,
    stripVTControlCharacters: (s) => String(s).replace(/\u001b\[[0-9;]*m/g, ""),
    toUSVString: (s) => String(s),
  };

  function deepEqual(a, b, strict) {
    if (strict ? Object.is(a, b) : a == b) return true;
    if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
    if (strict && Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false;
    if (a instanceof Date && b instanceof Date) return a.getTime() === b.getTime();
    if (a instanceof RegExp && b instanceof RegExp) return String(a) === String(b);
    if (ArrayBuffer.isView(a) && ArrayBuffer.isView(b)) {
      if (a.length !== b.length) return false;
      for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
      return true;
    }
    if (a instanceof Map && b instanceof Map) {
      if (a.size !== b.size) return false;
      for (const [k, v] of a) if (!b.has(k) || !deepEqual(v, b.get(k), strict)) return false;
      return true;
    }
    if (a instanceof Set && b instanceof Set) {
      if (a.size !== b.size) return false;
      for (const v of a) if (!b.has(v)) return false;
      return true;
    }
    const ka = Object.keys(a);
    const kb = Object.keys(b);
    if (ka.length !== kb.length) return false;
    return ka.every((k) => Object.prototype.hasOwnProperty.call(b, k) && deepEqual(a[k], b[k], strict));
  }

  // -------------------------------------------------------------------------
  // path (POSIX)

  const windows = () => __in.platform === "win32";
  function normalizeArray(parts, absolute) {
    const out = [];
    for (const p of parts) {
      if (!p || p === ".") continue;
      if (p === "..") {
        if (out.length && out[out.length - 1] !== "..") out.pop();
        else if (!absolute) out.push("..");
      } else out.push(p);
    }
    return out;
  }
  const path = {
    sep: "/",
    delimiter: ":",
    normalize(p) {
      p = String(p);
      if (p === "") return ".";
      const absolute = p.startsWith("/");
      const trailing = p.endsWith("/");
      let out = normalizeArray(p.split("/"), absolute).join("/");
      if (!out && !absolute) out = ".";
      if (out && trailing) out += "/";
      return (absolute ? "/" : "") + out;
    },
    join(...parts) {
      const joined = parts.filter((p) => { if (typeof p !== "string") throw new TypeError("The \"path\" argument must be of type string"); return p !== ""; }).join("/");
      return path.normalize(joined || ".");
    },
    resolve(...parts) {
      let resolved = "";
      for (let i = parts.length - 1; i >= -1 && !path.isAbsolute(resolved); i--) {
        const p = i >= 0 ? parts[i] : process.cwd();
        if (typeof p !== "string") throw new TypeError("The \"path\" argument must be of type string");
        if (!p) continue;
        resolved = p + (resolved ? "/" + resolved : "");
      }
      // A drive (C:) stays in front.
      const drive = /^[A-Za-z]:/.exec(resolved);
      const rest = drive ? resolved.slice(2) : resolved;
      const out = normalizeArray(rest.split(windows() ? /[\\/]/ : "/"), true).join("/");
      return (drive ? drive[0] : "") + "/" + out;
    },
    // On Windows, C:\x and \\server are absolute too.
    isAbsolute: (p) => (windows() ? /^(\/|[A-Za-z]:[\\/]|\\\\)/ : /^\//).test(String(p)),
    relative(from, to) {
      const f = path.resolve(from).split("/").filter(Boolean);
      const t = path.resolve(to).split("/").filter(Boolean);
      let i = 0;
      while (i < f.length && i < t.length && f[i] === t[i]) i++;
      return [...Array(f.length - i).fill(".."), ...t.slice(i)].join("/");
    },
    dirname(p) {
      p = String(p);
      if (!p) return ".";
      const trimmed = p.replace(/\/+$/, "") || "/";
      const i = trimmed.lastIndexOf("/");
      if (i < 0) return ".";
      if (i === 0) return "/";
      return trimmed.slice(0, i);
    },
    basename(p, ext) {
      let base = String(p).replace(/\/+$/, "");
      base = base.slice(base.lastIndexOf("/") + 1);
      if (ext && base.endsWith(ext) && base !== ext) base = base.slice(0, -ext.length);
      return base;
    },
    extname(p) {
      const base = path.basename(p);
      const i = base.lastIndexOf(".");
      return i <= 0 ? "" : base.slice(i);
    },
    parse(p) {
      const root = String(p).startsWith("/") ? "/" : "";
      const base = path.basename(p);
      const ext = path.extname(p);
      const dir = path.dirname(p);
      return { root, dir: dir === "." && !String(p).includes("/") ? "" : dir, base, ext, name: ext ? base.slice(0, -ext.length) : base };
    },
    format(o) {
      const dir = o.dir || o.root || "";
      const base = o.base || (o.name || "") + (o.ext || "");
      return dir ? (dir === o.root ? dir + base : dir + "/" + base) : base;
    },
    toNamespacedPath: (p) => p,
  };
  path.posix = path;
  path.win32 = path;

  // -------------------------------------------------------------------------
  // URL, URLSearchParams, querystring

  const enc = (s) => encodeURIComponent(s).replace(/%20/g, "+").replace(/[!'()~]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase());
  const dec = (s) => { try { return decodeURIComponent(String(s).replace(/\+/g, " ")); } catch (e) { return s; } };

  class URLSearchParams {
    constructor(init) {
      this._list = [];
      this._url = null;
      if (typeof init === "string") this._parse(init);
      else if (init instanceof URLSearchParams) this._list = init._list.map((p) => p.slice());
      else if (init && typeof init[Symbol.iterator] === "function") for (const [k, v] of init) this._list.push([String(k), String(v)]);
      else if (init && typeof init === "object") for (const k of Object.keys(init)) this._list.push([k, String(init[k])]);
    }
    _parse(s) {
      this._list = [];
      s = String(s).replace(/^\?/, "");
      if (!s) return;
      for (const part of s.split("&")) {
        if (!part) continue;
        const i = part.indexOf("=");
        this._list.push(i < 0 ? [dec(part), ""] : [dec(part.slice(0, i)), dec(part.slice(i + 1))]);
      }
    }
    _update() { if (this._url) this._url._setSearch(this.toString()); }
    get size() { return this._list.length; }
    append(k, v) { this._list.push([String(k), String(v)]); this._update(); }
    delete(k) { this._list = this._list.filter(([n]) => n !== String(k)); this._update(); }
    get(k) { const p = this._list.find(([n]) => n === String(k)); return p ? p[1] : null; }
    getAll(k) { return this._list.filter(([n]) => n === String(k)).map((p) => p[1]); }
    has(k) { return this._list.some(([n]) => n === String(k)); }
    set(k, v) {
      const i = this._list.findIndex(([n]) => n === String(k));
      if (i < 0) this._list.push([String(k), String(v)]);
      else {
        this._list[i][1] = String(v);
        this._list = this._list.filter(([n], j) => j <= i || n !== String(k));
      }
      this._update();
    }
    sort() { this._list.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)); this._update(); }
    forEach(fn, self) { for (const [k, v] of this._list) fn.call(self, v, k, this); }
    keys() { return this._list.map((p) => p[0])[Symbol.iterator](); }
    values() { return this._list.map((p) => p[1])[Symbol.iterator](); }
    entries() { return this._list.map((p) => p.slice())[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
    toString() { return this._list.map(([k, v]) => enc(k) + "=" + enc(v)).join("&"); }
    get [Symbol.toStringTag]() { return "URLSearchParams"; }
  }

  const URL_PARTS = ["href", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"];
  class URL {
    constructor(input, base) {
      const parts = native.url(String(input), base === undefined ? null : String(base instanceof URL ? base.href : base));
      if (parts === "null") {
        const e = new TypeError("Invalid URL: " + input);
        e.code = "ERR_INVALID_URL";
        e.input = String(input);
        throw e;
      }
      this._set(JSON.parse(parts));
      this._params = new URLSearchParams(this._p.search);
      this._params._url = this;
    }
    _set(p) { this._p = p; }
    _setSearch(s) {
      const next = native.urlSet(this._p.href, "search", s);
      if (next !== "null") this._set(JSON.parse(native.url(next, null)));
    }
    get origin() { return this._p.origin; }
    get searchParams() { return this._params; }
    toString() { return this._p.href; }
    toJSON() { return this._p.href; }
    static canParse(input, base) { try { new URL(input, base); return true; } catch (e) { return false; } }
    get [Symbol.toStringTag]() { return "URL"; }
  }
  for (const part of URL_PARTS) {
    Object.defineProperty(URL.prototype, part, {
      get() { return this._p[part]; },
      set(value) {
        const next = native.urlSet(this._p.href, part, String(value));
        if (next === "null") {
          if (part === "href") throw new TypeError("Invalid URL: " + value);
          return;
        }
        this._set(JSON.parse(native.url(next, null)));
        if (part === "search" || part === "href") this._params._parse(this._p.search);
      },
      enumerable: true,
      configurable: true,
    });
  }
  define("URL", URL);
  define("URLSearchParams", URLSearchParams);

  const querystring = {
    parse(s, sep = "&", eq = "=", options = {}) {
      const out = Object.create(null);
      if (typeof s !== "string" || !s) return out;
      const decodeFn = options.decodeURIComponent || dec;
      let parts = s.split(sep);
      if (options.maxKeys > 0) parts = parts.slice(0, options.maxKeys);
      for (const part of parts) {
        if (!part) continue;
        const i = part.indexOf(eq);
        const k = decodeFn(i < 0 ? part : part.slice(0, i));
        const v = i < 0 ? "" : decodeFn(part.slice(i + eq.length));
        if (k in out) out[k] = [].concat(out[k], v);
        else out[k] = v;
      }
      return out;
    },
    stringify(obj, sep = "&", eq = "=", options = {}) {
      if (!obj || typeof obj !== "object") return "";
      const encodeFn = options.encodeURIComponent || querystring.escape;
      const val = (v) => (typeof v === "string" ? v : typeof v === "number" && isFinite(v) ? String(v) : typeof v === "boolean" || typeof v === "bigint" ? String(v) : "");
      return Object.keys(obj).map((k) => {
        const v = obj[k];
        if (Array.isArray(v)) return v.map((x) => encodeFn(k) + eq + encodeFn(val(x))).join(sep);
        return encodeFn(k) + eq + encodeFn(val(v));
      }).filter(Boolean).join(sep);
    },
    escape: (s) => encodeURIComponent(s).replace(/[!'()*]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase()),
    unescape: dec,
  };
  querystring.decode = querystring.parse;
  querystring.encode = querystring.stringify;

  // Node's legacy url module.
  const urlModule = {
    URL,
    URLSearchParams,
    parse(s, parseQuery, slashesDenoteHost) {
      const out = { protocol: null, slashes: null, auth: null, host: null, port: null, hostname: null, hash: null, search: null, query: null, pathname: null, path: null, href: String(s) };
      const m = /^(?:([a-zA-Z][\w+.-]*:))?(\/\/)?(?:([^@/?#]*)@)?([^/?#:]*|\[[^\]]*\])?(?::(\d*))?([^?#]*)(\?[^#]*)?(#.*)?$/.exec(String(s).trim());
      if (m) {
        out.protocol = m[1] ? m[1].toLowerCase() : null;
        out.slashes = m[2] ? true : null;
        const hasHost = !!m[2] || (slashesDenoteHost && false);
        if (hasHost) {
          out.auth = m[3] ? dec(m[3]) : null;
          out.hostname = (m[4] || "").toLowerCase();
          out.port = m[5] || null;
          out.host = out.hostname + (out.port ? ":" + out.port : "");
          out.pathname = m[6] || (out.protocol && /^(https?|ftp|ws|wss|file):$/.test(out.protocol) ? "/" : m[6] || null);
        } else {
          out.pathname = (m[4] || "") + (m[5] ? ":" + m[5] : "") + (m[6] || "") || null;
        }
        out.search = m[7] || null;
        out.query = m[7] ? m[7].slice(1) : null;
        out.hash = m[8] || null;
        out.path = (out.pathname || "") + (out.search || "") || null;
      }
      if (parseQuery) out.query = querystring.parse(out.query || "");
      return out;
    },
    format(u) {
      if (typeof u === "string") return u;
      if (u instanceof URL) return u.href;
      const protocol = u.protocol ? (u.protocol.endsWith(":") ? u.protocol : u.protocol + ":") : "";
      const host = u.host || (u.hostname ? u.hostname + (u.port ? ":" + u.port : "") : "");
      const auth = u.auth ? encodeURIComponent(u.auth).replace(/%3A/i, ":") + "@" : "";
      let search = u.search || "";
      if (!search && u.query && typeof u.query === "object") {
        const q = querystring.stringify(u.query);
        search = q ? "?" + q : "";
      } else if (!search && typeof u.query === "string" && u.query) search = "?" + u.query;
      const slashes = u.slashes || /^(https?|ftp|ws|wss|file):$/.test(protocol) || host ? "//" : "";
      return protocol + (host ? slashes + auth + host : "") + (u.pathname || "") + search + (u.hash || "");
    },
    resolve(from, to) { return new URL(to, new URL(from, "resolve://")).href.replace(/^resolve:\/\//, ""); },
    fileURLToPath(u) { const p = typeof u === "string" ? new URL(u) : u; if (p.protocol !== "file:") throw new TypeError("The URL must be of scheme file"); return decodeURIComponent(p.pathname); },
    pathToFileURL(p) { return new URL("file://" + encodeURI(path.resolve(p))); },
    domainToASCII: (d) => native.domainToAscii(String(d)),
    domainToUnicode: (d) => String(d),
  };

  // -------------------------------------------------------------------------
  // process

  const cwd = __in.cwd || "/";
  const process = new EventEmitter();
  Object.assign(process, {
    title: "node",
    version: "v20.18.0",
    versions: { node: "20.18.0", v8: "11.3.244.8", uv: "1.46.0", modules: "115", quickjs: "ng" },
    arch: "x64",
    platform: __in.platform || "linux",
    release: { name: "node" },
    argv: ["node", "bruno"],
    execArgv: [],
    execPath: "/usr/bin/node",
    pid: 1,
    ppid: 0,
    exitCode: undefined,
    env: __vars.process,
    cwd: () => cwd,
    chdir: () => { throw new Error("process.chdir() is not available in scripts"); },
    umask: () => 0o22,
    uptime: () => (Date.now() - started) / 1000,
    hrtime: Object.assign(
      (prev) => {
        const t = performance.now();
        let s = Math.floor(t / 1000);
        let ns = Math.floor((t % 1000) * 1e6);
        if (prev) { s -= prev[0]; ns -= prev[1]; if (ns < 0) { s--; ns += 1e9; } }
        return [s, ns];
      },
      { bigint: () => BigInt(Math.floor(performance.now() * 1e6)) },
    ),
    memoryUsage: Object.assign(() => ({ rss: 0, heapTotal: 0, heapUsed: 0, external: 0, arrayBuffers: 0 }), { rss: () => 0 }),
    cpuUsage: () => ({ user: 0, system: 0 }),
    nextTick: (fn, ...args) => queueMicrotask(() => fn(...args)),
    emitWarning: () => {},
    exit: () => { throw new Error("process.exit() is not available in scripts"); },
    abort: () => { throw new Error("process.abort() is not available in scripts"); },
    binding: () => { throw new Error("No such module"); },
    stdout: { write: (s) => { console.log(String(s).replace(/\n$/, "")); return true; }, isTTY: false, columns: 80 },
    stderr: { write: (s) => { console.error(String(s).replace(/\n$/, "")); return true; }, isTTY: false, columns: 80 },
    stdin: { isTTY: false },
    features: {},
    config: { variables: {} },
  });
  const started = Date.now();
  define("process", process);
  define("global", G);

  // timers
  const timers = {
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    setImmediate,
    clearImmediate,
    promises: {
      setTimeout: (ms, value) => new Promise((resolve) => setTimeout(() => resolve(value), ms)),
      setImmediate: (value) => new Promise((resolve) => setImmediate(() => resolve(value))),
      scheduler: { wait: (ms) => new Promise((resolve) => setTimeout(resolve, ms)), yield: () => Promise.resolve() },
    },
  };

  // -------------------------------------------------------------------------
  // crypto (the hashes, HMAC, PBKDF2 and random bytes are Rust's)

  const toBytes = (data, inputEncoding) => {
    if (typeof data === "string") return encode(data, inputEncoding || "utf8");
    if (data instanceof KeyObject) return data._key;
    if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    if (data instanceof ArrayBuffer) return new Uint8Array(data);
    throw new TypeError("The \"data\" argument must be of type string or an instance of Buffer, TypedArray, or DataView.");
  };
  const output = (bytes, enc) => {
    const b = Buffer.from(bytes);
    return enc && enc !== "buffer" ? b.toString(enc) : b;
  };
  const concatBytes = (chunks) => {
    const total = chunks.reduce((n, c) => n + c.length, 0);
    const out = new Uint8Array(total);
    let at = 0;
    for (const c of chunks) { out.set(c, at); at += c.length; }
    return out;
  };
  const HASHES = ["md5", "sha1", "sha224", "sha256", "sha384", "sha512", "sha512-224", "sha512-256"];
  const algo = (name) => {
    const a = String(name).toLowerCase().replace(/^rsa-/, "");
    if (!HASHES.includes(a) && !HASHES.includes(a.replace("-", ""))) {
      throw new Error("Digest method not supported");
    }
    return a;
  };

  class Hash {
    constructor(alg, key) {
      this._alg = algo(alg);
      this._key = key;
      this._chunks = [];
      this._done = false;
    }
    update(data, inputEncoding) {
      if (this._done) throw new Error("Digest already called");
      this._chunks.push(toBytes(data, inputEncoding));
      return this;
    }
    digest(enc) {
      if (this._done) throw new Error("Digest already called");
      this._done = true;
      const data = toBinary(concatBytes(this._chunks));
      const bytes = this._key === undefined
        ? native.hash(this._alg, data)
        : native.hmac(this._alg, toBinary(this._key), data);
      return output(bytes, enc);
    }
    copy() {
      const h = new Hash(this._alg, this._key);
      h._chunks = this._chunks.slice();
      return h;
    }
    // Stream-like use (hash.write / end / read).
    write(data, enc) { this.update(data, enc); return true; }
    end(data, enc) { if (data !== undefined) this.update(data, enc); this._result = this.digest(); }
    read() { return this._result || null; }
  }

  class KeyObject {
    constructor(type, key) {
      this.type = type;
      this._key = key;
    }
    get symmetricKeySize() { return this.type === "secret" ? this._key.length : undefined; }
    export(options) {
      const b = Buffer.from(this._key);
      if (options && options.format === "jwk") return { kty: "oct", k: b.toString("base64url") };
      return b;
    }
    equals(other) { return other instanceof KeyObject && Buffer.from(this._key).equals(Buffer.from(other._key)); }
  }

  const unsupported = (what) => () => {
    const e = new Error("crypto." + what + " is not available in the IDE's scripts (no public-key cryptography); hashes, HMAC, PBKDF2 and random values are");
    e.code = "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM";
    throw e;
  };

  function randomBytes(n, cb) {
    const b = Buffer.from(native.random(n >>> 0));
    if (typeof cb === "function") { queueMicrotask(() => cb(null, b)); return undefined; }
    return b;
  }
  function randomFillSync(view, offset = 0, size) {
    const u8 = new Uint8Array(view.buffer || view, view.byteOffset || 0, view.byteLength);
    const n = size === undefined ? u8.length - offset : size;
    u8.set(native.random(n), offset);
    return view;
  }
  function getRandomValues(view) {
    if (!ArrayBuffer.isView(view)) throw new TypeError("The data argument must be an integer-type TypedArray");
    if (view.byteLength > 65536) {
      const e = new Error("The ArrayBufferView's byte length (" + view.byteLength + ") exceeds the number of bytes of entropy available via this API (65536)");
      e.name = "QuotaExceededError";
      throw e;
    }
    randomFillSync(view);
    return view;
  }
  function randomUUID() {
    const b = native.random(16);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    const h = hexEncode(b);
    return h.slice(0, 8) + "-" + h.slice(8, 12) + "-" + h.slice(12, 16) + "-" + h.slice(16, 20) + "-" + h.slice(20);
  }
  function randomInt(min, max, cb) {
    if (max === undefined || typeof max === "function") { cb = max; max = min; min = 0; }
    const range = max - min;
    const b = native.random(6);
    let n = 0;
    for (let i = 0; i < 6; i++) n = n * 256 + b[i];
    const v = min + (n % range);
    if (typeof cb === "function") { queueMicrotask(() => cb(null, v)); return undefined; }
    return v;
  }
  function timingSafeEqual(a, b) {
    const x = toBytes(a);
    const y = toBytes(b);
    if (x.length !== y.length) {
      const e = new RangeError("Input buffers must have the same byte length");
      e.code = "ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH";
      throw e;
    }
    let diff = 0;
    for (let i = 0; i < x.length; i++) diff |= x[i] ^ y[i];
    return diff === 0;
  }
  function pbkdf2Sync(password, salt, iterations, keylen, digest) {
    return Buffer.from(native.pbkdf2(algo(digest || "sha1"), toBinary(toBytes(password)), toBinary(toBytes(salt)), iterations >>> 0, keylen >>> 0));
  }
  // WebCrypto: digests, HMAC (raw and JWK keys) and PBKDF2 — what jose
  // and friends need for HS256 tokens; the public-key algorithms reject.
  class CryptoKey {
    constructor(type, algorithm, extractable, usages, key) {
      this.type = type;
      this.algorithm = algorithm;
      this.extractable = extractable;
      this.usages = usages;
      Object.defineProperty(this, "_key", { value: key });
    }
    get [Symbol.toStringTag]() { return "CryptoKey"; }
  }
  const subtleHash = (h) => {
    const name = String((h && h.name) || h || "").toUpperCase();
    const map = { "SHA-1": "sha1", "SHA-256": "sha256", "SHA-384": "sha384", "SHA-512": "sha512" };
    if (!map[name]) throw notSupported("Unrecognized hash " + name);
    return { name, alg: map[name] };
  };
  const algName = (a) => String((a && a.name) || a || "").toUpperCase();
  function notSupported(message) {
    const e = new Error(message + " (WebCrypto in the IDE's scripts: SHA digests, HMAC and PBKDF2)");
    e.name = "NotSupportedError";
    return e;
  }
  const buffer = (u8) => u8.slice().buffer;
  const subtle = {
    async digest(algorithm, data) {
      return buffer(native.hash(subtleHash(algorithm).alg, toBinary(toBytes(data))));
    },
    async importKey(format, keyData, algorithm, extractable, usages) {
      const name = algName(algorithm);
      let raw;
      if (format === "raw") raw = Uint8Array.from(toBytes(keyData));
      else if (format === "jwk" && keyData && keyData.kty === "oct") raw = b64Decode(keyData.k || "");
      else throw notSupported("Key format " + format + " for " + name);
      if (name === "HMAC") {
        const hash = subtleHash(algorithm.hash);
        return new CryptoKey("secret", { name, hash: { name: hash.name }, length: raw.length * 8 }, !!extractable, usages || [], raw);
      }
      if (name === "PBKDF2") return new CryptoKey("secret", { name }, false, usages || [], raw);
      throw notSupported("Algorithm " + name);
    },
    async exportKey(format, key) {
      if (!key.extractable) throw new Error("key is not extractable");
      if (format === "raw") return buffer(key._key);
      if (format === "jwk") return { kty: "oct", k: b64Encode(key._key, true), alg: "HS" + subtleHash(key.algorithm.hash).name.slice(4), ext: true, key_ops: key.usages };
      throw notSupported("Key format " + format);
    },
    async generateKey(algorithm, extractable, usages) {
      const name = algName(algorithm);
      if (name !== "HMAC") throw notSupported("Algorithm " + name);
      const hash = subtleHash(algorithm.hash);
      const bytes = native.random(algorithm.length ? algorithm.length / 8 : hash.alg === "sha384" || hash.alg === "sha512" ? 128 : 64);
      return new CryptoKey("secret", { name, hash: { name: hash.name }, length: bytes.length * 8 }, !!extractable, usages || [], bytes);
    },
    async sign(algorithm, key, data) {
      if (algName(algorithm) !== "HMAC" || algName(key.algorithm) !== "HMAC") throw notSupported("Algorithm " + algName(algorithm));
      return buffer(native.hmac(subtleHash(key.algorithm.hash).alg, toBinary(key._key), toBinary(toBytes(data))));
    },
    async verify(algorithm, key, signature, data) {
      const mac = new Uint8Array(await subtle.sign(algorithm, key, data));
      const sig = toBytes(signature);
      return mac.length === sig.length && timingSafeEqual(mac, sig);
    },
    async deriveBits(algorithm, key, length) {
      if (algName(algorithm) !== "PBKDF2") throw notSupported("Algorithm " + algName(algorithm));
      return buffer(native.pbkdf2(subtleHash(algorithm.hash).alg, toBinary(key._key), toBinary(toBytes(algorithm.salt)), algorithm.iterations >>> 0, length / 8));
    },
  };
  for (const name of ["encrypt", "decrypt", "deriveKey", "wrapKey", "unwrapKey"]) {
    subtle[name] = async () => { throw notSupported("crypto.subtle." + name); };
  }
  const webcrypto = { getRandomValues, randomUUID, subtle, CryptoKey };
  if (typeof G.CryptoKey === "undefined") define("CryptoKey", CryptoKey);
  const crypto = {
    createHash: (alg) => new Hash(alg),
    createHmac: (alg, key) => new Hash(alg, toBytes(key)),
    hash: (alg, data, enc = "hex") => new Hash(alg).update(data).digest(enc),
    getHashes: () => HASHES.slice(),
    getCiphers: () => [],
    getCurves: () => [],
    randomBytes,
    pseudoRandomBytes: randomBytes,
    randomFillSync,
    randomFill: (view, ...rest) => { const cb = rest.pop(); randomFillSync(view, ...rest); queueMicrotask(() => cb(null, view)); },
    randomUUID,
    randomInt,
    getRandomValues,
    timingSafeEqual,
    pbkdf2Sync,
    pbkdf2: (p, s, i, k, d, cb) => { let r; try { r = pbkdf2Sync(p, s, i, k, d); } catch (e) { queueMicrotask(() => cb(e)); return; } queueMicrotask(() => cb(null, r)); },
    createSecretKey: (key, enc) => new KeyObject("secret", Uint8Array.from(toBytes(key, enc))),
    KeyObject,
    createPublicKey: unsupported("createPublicKey"),
    createPrivateKey: unsupported("createPrivateKey"),
    createSign: unsupported("createSign"),
    createVerify: unsupported("createVerify"),
    sign: unsupported("sign"),
    verify: unsupported("verify"),
    createCipheriv: unsupported("createCipheriv"),
    createDecipheriv: unsupported("createDecipheriv"),
    publicEncrypt: unsupported("publicEncrypt"),
    privateDecrypt: unsupported("privateDecrypt"),
    generateKeyPairSync: unsupported("generateKeyPairSync"),
    createDiffieHellman: unsupported("createDiffieHellman"),
    createECDH: unsupported("createECDH"),
    scryptSync: unsupported("scryptSync"),
    webcrypto,
    subtle: webcrypto.subtle,
    constants: {},
  };
  define("crypto", webcrypto);

  // -------------------------------------------------------------------------
  // fs: synchronous, kept to the collection's folder (and the roots in
  // `scripts.additionalContextRoots`); callbacks and promises on top.

  function fsError(e) {
    const message = String((e && e.message) || e);
    const err = new Error(message);
    const m = /^([A-Z]+):/.exec(message);
    if (m) err.code = m[1];
    const p = /'([^']*)'$/.exec(message);
    if (p) err.path = p[1];
    return err;
  }
  const fsCall = (fn) => (...args) => { try { return fn(...args); } catch (e) { throw fsError(e); } };
  const pathOf = (p) => (p instanceof URL ? urlModule.fileURLToPath(p) : Buffer.isBuffer(p) ? p.toString() : String(p));

  class Stats {
    constructor(s) {
      Object.assign(this, {
        dev: 0, ino: 0, mode: s.mode, nlink: 1, uid: 0, gid: 0, rdev: 0, size: s.size, blksize: 4096,
        blocks: Math.ceil(s.size / 512), atimeMs: s.atimeMs, mtimeMs: s.mtimeMs, ctimeMs: s.mtimeMs,
        birthtimeMs: s.birthtimeMs, atime: new Date(s.atimeMs), mtime: new Date(s.mtimeMs),
        ctime: new Date(s.mtimeMs), birthtime: new Date(s.birthtimeMs),
      });
      this._s = s;
    }
    isFile() { return this._s.file; }
    isDirectory() { return this._s.dir; }
    isSymbolicLink() { return this._s.link; }
    isFIFO() { return false; }
    isSocket() { return false; }
    isBlockDevice() { return false; }
    isCharacterDevice() { return false; }
  }
  const readOptions = (o) => (typeof o === "string" ? { encoding: o } : o || {});

  const fsSync = {
    readFileSync: fsCall((p, options) => {
      const o = readOptions(options);
      const b = Buffer.from(native.fsRead(pathOf(p)));
      return o.encoding ? b.toString(o.encoding) : b;
    }),
    writeFileSync: fsCall((p, data, options) => {
      const o = readOptions(options);
      const append = o.flag === "a" || o.flag === "a+";
      native.fsWrite(pathOf(p), toBinary(typeof data === "string" ? encode(data, o.encoding) : toBytes(data)), append);
    }),
    appendFileSync: fsCall((p, data, options) => {
      const o = readOptions(options);
      native.fsWrite(pathOf(p), toBinary(typeof data === "string" ? encode(data, o.encoding) : toBytes(data)), true);
    }),
    existsSync: (p) => { try { return native.fsStat(pathOf(p), true) !== "null"; } catch (e) { return false; } },
    statSync: fsCall((p, o) => {
      const s = JSON.parse(native.fsStat(pathOf(p), true));
      if (!s) {
        if (o && o.throwIfNoEntry === false) return undefined;
        throw new Error("ENOENT: no such file or directory, stat '" + pathOf(p) + "'");
      }
      return new Stats(s);
    }),
    lstatSync: fsCall((p) => {
      const s = JSON.parse(native.fsStat(pathOf(p), false));
      if (!s) throw new Error("ENOENT: no such file or directory, lstat '" + pathOf(p) + "'");
      return new Stats(s);
    }),
    readdirSync: fsCall((p, options) => {
      const o = readOptions(options);
      const entries = JSON.parse(native.fsReaddir(pathOf(p)));
      if (o.withFileTypes) {
        return entries.map((e) => ({
          name: e.name, parentPath: pathOf(p), path: pathOf(p),
          isFile: () => e.file, isDirectory: () => e.dir, isSymbolicLink: () => e.link,
          isFIFO: () => false, isSocket: () => false, isBlockDevice: () => false, isCharacterDevice: () => false,
        }));
      }
      return entries.map((e) => e.name);
    }),
    mkdirSync: fsCall((p, options) => { native.fsMkdir(pathOf(p), !!(options && (options === true || options.recursive))); return undefined; }),
    rmSync: fsCall((p, options) => native.fsRm(pathOf(p), !!(options && options.recursive), !!(options && options.force))),
    rmdirSync: fsCall((p, options) => native.fsRm(pathOf(p), !!(options && options.recursive), false)),
    unlinkSync: fsCall((p) => native.fsRm(pathOf(p), false, false)),
    renameSync: fsCall((a, b) => native.fsRename(pathOf(a), pathOf(b))),
    copyFileSync: fsCall((a, b) => native.fsCopy(pathOf(a), pathOf(b))),
    realpathSync: fsCall((p) => native.fsRealpath(pathOf(p))),
    accessSync: fsCall((p) => { if (native.fsStat(pathOf(p), true) === "null") throw new Error("ENOENT: no such file or directory, access '" + pathOf(p) + "'"); }),
    mkdtempSync: fsCall((prefix) => { const p = prefix + hexEncode(native.random(3)); native.fsMkdir(p, true); return p; }),
  };
  fsSync.realpathSync.native = fsSync.realpathSync;
  const fs = Object.assign({}, fsSync, {
    constants: { F_OK: 0, R_OK: 4, W_OK: 2, X_OK: 1, O_RDONLY: 0, O_WRONLY: 1, O_RDWR: 2, COPYFILE_EXCL: 1 },
    F_OK: 0, R_OK: 4, W_OK: 2, X_OK: 1,
    Stats,
    createReadStream: (p, options) => {
      const s = new Readable({ read() {} });
      queueMicrotask(() => {
        try {
          const data = fsSync.readFileSync(p);
          const o = readOptions(options);
          s.push(o.encoding ? data.toString(o.encoding) : data);
          s.push(null);
        } catch (e) { s.destroy(e); }
      });
      return s;
    },
    createWriteStream: (p, options) => {
      const o = readOptions(options);
      let first = !(o.flags === "a");
      return new Writable({
        write(chunk, encoding, cb) {
          try {
            (first ? fsSync.writeFileSync : fsSync.appendFileSync)(p, chunk);
            first = false;
            cb();
          } catch (e) { cb(e); }
        },
      });
    },
  });
  const promises = {};
  for (const name of Object.keys(fsSync)) {
    if (!name.endsWith("Sync")) continue;
    const base = name.slice(0, -4);
    if (base === "exists") {
      fs.exists = (p, cb) => queueMicrotask(() => cb(fsSync.existsSync(p)));
      continue;
    }
    fs[base] = (...args) => {
      const cb = typeof args[args.length - 1] === "function" ? args.pop() : null;
      let result;
      let error = null;
      try { result = fsSync[name](...args); } catch (e) { error = e; }
      if (cb) queueMicrotask(() => (error ? cb(error) : cb(null, result)));
    };
    promises[base] = (...args) => new Promise((resolve, reject) => {
      try { resolve(fsSync[name](...args)); } catch (e) { reject(e); }
    });
  }
  fs.promises = promises;

  // -------------------------------------------------------------------------
  // os

  const os = {
    EOL: "\n",
    platform: () => process.platform,
    type: () => (process.platform === "win32" ? "Windows_NT" : process.platform === "darwin" ? "Darwin" : "Linux"),
    release: () => "",
    arch: () => process.arch,
    hostname: () => "localhost",
    homedir: () => (__vars.process.HOME || __vars.process.USERPROFILE || "/"),
    tmpdir: () => cwd,
    endianness: () => "LE",
    cpus: () => [],
    totalmem: () => 0,
    freemem: () => 0,
    uptime: () => 0,
    loadavg: () => [0, 0, 0],
    networkInterfaces: () => ({}),
    userInfo: () => ({ username: __vars.process.USER || "", homedir: os.homedir(), shell: null, uid: -1, gid: -1 }),
    constants: { signals: {}, errno: {} },
    devNull: "/dev/null",
  };

  // -------------------------------------------------------------------------
  // string_decoder

  class StringDecoder {
    constructor(encoding = "utf8") {
      this.encoding = normEnc(encoding);
      this._rest = new Uint8Array(0);
    }
    write(buf) {
      if (typeof buf === "string") return buf;
      let bytes = concatBytes([this._rest, toBytes(buf)]);
      if (this.encoding === "utf8") {
        // Keep an incomplete character for the next write.
        let cut = bytes.length;
        for (let i = Math.max(0, bytes.length - 3); i < bytes.length; i++) {
          const b = bytes[i];
          const need = b >= 0xf0 ? 4 : b >= 0xe0 ? 3 : b >= 0xc0 ? 2 : 1;
          if (need > 1 && i + need > bytes.length) { cut = i; break; }
        }
        this._rest = bytes.slice(cut);
        bytes = bytes.subarray(0, cut);
      } else if (this.encoding === "utf16le" && bytes.length % 2) {
        this._rest = bytes.slice(bytes.length - 1);
        bytes = bytes.subarray(0, bytes.length - 1);
      } else if (this.encoding === "base64" && bytes.length % 3) {
        const cut = bytes.length - (bytes.length % 3);
        this._rest = bytes.slice(cut);
        bytes = bytes.subarray(0, cut);
      } else {
        this._rest = new Uint8Array(0);
      }
      return decode(bytes, this.encoding);
    }
    end(buf) {
      let out = buf === undefined ? "" : this.write(buf);
      if (this._rest.length) out += decode(this._rest, this.encoding);
      this._rest = new Uint8Array(0);
      return out;
    }
  }

  // -------------------------------------------------------------------------
  // stream: the parts libraries use (events, push/read, pipe, write/end,
  // transforms), without back-pressure.

  function Stream(options) {
    EventEmitter.call(this);
    this._opts = options || {};
  }
  Object.setPrototypeOf(Stream.prototype, EventEmitter.prototype);
  Object.setPrototypeOf(Stream, EventEmitter);
  Stream.prototype.pipe = function (dest, options) {
    this.on("data", (chunk) => dest.write(chunk));
    if (!options || options.end !== false) this.on("end", () => dest.end && dest.end());
    if (typeof this.resume === "function") this.resume();
    if (dest.emit) dest.emit("pipe", this);
    return dest;
  };

  function Readable(options) {
    if (!(this instanceof Readable)) return new Readable(options);
    Stream.call(this, options);
    this._buffer = [];
    this._flowing = null;
    this._ended = false;
    this._endEmitted = false;
    this._encoding = (options && options.encoding) || null;
    this._objectMode = !!(options && (options.objectMode || options.readableObjectMode));
    this.readable = true;
    this.destroyed = false;
    if (options && typeof options.read === "function") this._read = options.read;
    if (options && typeof options.destroy === "function") this._destroy = options.destroy;
  }
  Object.setPrototypeOf(Readable.prototype, Stream.prototype);
  Object.setPrototypeOf(Readable, Stream);
  Readable.prototype._read = function () {};
  Readable.prototype.push = function (chunk, encoding) {
    if (chunk === null) {
      this._ended = true;
      this._schedule();
      return false;
    }
    if (typeof chunk === "string" && !this._objectMode) chunk = Buffer.from(chunk, encoding);
    this._buffer.push(chunk);
    this._schedule();
    return true;
  };
  Readable.prototype.unshift = function (chunk) { this._buffer.unshift(chunk); };
  Readable.prototype._schedule = function () {
    if (this._scheduled) return;
    this._scheduled = true;
    queueMicrotask(() => {
      this._scheduled = false;
      this._flow();
    });
  };
  Readable.prototype._flow = function () {
    if (this._flowing === false && !this._endedReadable) {
      if (this._buffer.length) this.emit("readable");
    }
    while (this._flowing && this._buffer.length) {
      let chunk = this._buffer.shift();
      if (this._encoding && Buffer.isBuffer(chunk)) chunk = chunk.toString(this._encoding);
      this.emit("data", chunk);
    }
    if (this._ended && this._buffer.length === 0 && !this._endEmitted && this._flowing !== false) {
      this._endEmitted = true;
      this.readable = false;
      this.emit("end");
      if (this._opts.emitClose !== false) queueMicrotask(() => this.emit("close"));
    } else if (!this._ended && this._flowing) {
      this._read(16384);
    }
  };
  Readable.prototype.on = function (name, fn) {
    EventEmitter.prototype.on.call(this, name, fn);
    if (name === "data" && this._flowing !== false) this.resume();
    if (name === "readable") { this._flowing = false; this._schedule(); }
    return this;
  };
  Readable.prototype.addListener = Readable.prototype.on;
  Readable.prototype.resume = function () {
    this._flowing = true;
    if (!this._started) { this._started = true; this._read(16384); }
    this._schedule();
    return this;
  };
  Readable.prototype.pause = function () { this._flowing = false; return this; };
  Readable.prototype.isPaused = function () { return this._flowing === false; };
  Readable.prototype.setEncoding = function (enc) { this._encoding = enc; return this; };
  Readable.prototype.read = function () {
    if (!this._started) { this._started = true; this._read(16384); }
    if (!this._buffer.length) {
      if (this._ended && !this._endEmitted) { this._flowing = true; this._schedule(); }
      return null;
    }
    let chunk = this._objectMode ? this._buffer.shift() : Buffer.concat(this._buffer.splice(0).map((c) => Buffer.from(c)));
    if (this._encoding && Buffer.isBuffer(chunk)) chunk = chunk.toString(this._encoding);
    return chunk;
  };
  Readable.prototype.destroy = function (err) {
    if (this.destroyed) return this;
    this.destroyed = true;
    const done = (e) => {
      if (e) this.emit("error", e);
      this.emit("close");
    };
    if (this._destroy) this._destroy(err || null, done);
    else queueMicrotask(() => done(err));
    return this;
  };
  Readable.prototype[Symbol.asyncIterator] = async function* () {
    const chunks = [];
    let done = false;
    let error = null;
    let wake = null;
    this.on("data", (c) => { chunks.push(c); if (wake) wake(); });
    this.on("end", () => { done = true; if (wake) wake(); });
    this.on("error", (e) => { error = e; if (wake) wake(); });
    while (true) {
      if (error) throw error;
      if (chunks.length) { yield chunks.shift(); continue; }
      if (done) return;
      await new Promise((resolve) => { wake = resolve; });
      wake = null;
    }
  };
  Readable.from = (iterable, options) => {
    const r = new Readable(Object.assign({ objectMode: true }, options));
    queueMicrotask(async () => {
      try {
        for await (const chunk of iterable) r.push(chunk);
        r.push(null);
      } catch (e) { r.destroy(e); }
    });
    return r;
  };

  function Writable(options) {
    if (!(this instanceof Writable)) return new Writable(options);
    Stream.call(this, options);
    this.writable = true;
    this.destroyed = false;
    this._finished = false;
    if (options && typeof options.write === "function") this._write = options.write;
    if (options && typeof options.writev === "function") this._writev = options.writev;
    if (options && typeof options.final === "function") this._final = options.final;
    if (options && typeof options.destroy === "function") this._destroy = options.destroy;
  }
  Object.setPrototypeOf(Writable.prototype, Stream.prototype);
  Object.setPrototypeOf(Writable, Stream);
  Writable.prototype._write = function (chunk, encoding, cb) { cb(); };
  Writable.prototype.write = function (chunk, encoding, cb) {
    if (typeof encoding === "function") { cb = encoding; encoding = undefined; }
    if (typeof chunk === "string" && !(this._opts.decodeStrings === false) && !this._opts.objectMode) {
      chunk = Buffer.from(chunk, encoding);
      encoding = "buffer";
    }
    this._write(chunk, encoding || "buffer", (err) => {
      if (err) this.emit("error", err);
      if (cb) cb(err);
    });
    return true;
  };
  Writable.prototype.end = function (chunk, encoding, cb) {
    if (typeof chunk === "function") { cb = chunk; chunk = undefined; }
    else if (typeof encoding === "function") { cb = encoding; encoding = undefined; }
    if (chunk !== undefined && chunk !== null) this.write(chunk, encoding);
    if (this._finished) { if (cb) cb(); return this; }
    this.writable = false;
    const finish = (err) => {
      if (err) { this.emit("error", err); return; }
      this._finished = true;
      this.emit("finish");
      if (cb) cb();
      if (this._opts.emitClose !== false) queueMicrotask(() => this.emit("close"));
    };
    if (this._final) this._final(finish);
    else queueMicrotask(() => finish());
    return this;
  };
  Writable.prototype.destroy = Readable.prototype.destroy;
  Writable.prototype.cork = function () {};
  Writable.prototype.uncork = function () {};
  Writable.prototype.setDefaultEncoding = function () { return this; };

  function Duplex(options) {
    if (!(this instanceof Duplex)) return new Duplex(options);
    Readable.call(this, options);
    Writable.call(this, options);
  }
  Object.setPrototypeOf(Duplex.prototype, Readable.prototype);
  for (const k of ["write", "end", "_write", "cork", "uncork", "setDefaultEncoding"]) {
    Duplex.prototype[k] = Writable.prototype[k];
  }
  Object.setPrototypeOf(Duplex, Readable);

  function Transform(options) {
    if (!(this instanceof Transform)) return new Transform(options);
    Duplex.call(this, options);
    if (options && typeof options.transform === "function") this._transform = options.transform;
    if (options && typeof options.flush === "function") this._flush = options.flush;
  }
  Object.setPrototypeOf(Transform.prototype, Duplex.prototype);
  Object.setPrototypeOf(Transform, Duplex);
  Transform.prototype._transform = function (chunk, encoding, cb) { cb(null, chunk); };
  Transform.prototype._write = function (chunk, encoding, cb) {
    this._transform(chunk, encoding, (err, data) => {
      if (data !== undefined && data !== null) this.push(data);
      cb(err);
    });
  };
  Transform.prototype._final = function (cb) {
    const done = (err, data) => {
      if (data !== undefined && data !== null) this.push(data);
      this.push(null);
      cb(err);
    };
    if (this._flush) this._flush(done);
    else done();
  };

  function PassThrough(options) {
    if (!(this instanceof PassThrough)) return new PassThrough(options);
    Transform.call(this, options);
  }
  Object.setPrototypeOf(PassThrough.prototype, Transform.prototype);
  Object.setPrototypeOf(PassThrough, Transform);

  function finished(stream, opts, cb) {
    if (typeof opts === "function") cb = opts;
    let called = false;
    const done = (e) => { if (!called) { called = true; cb(e); } };
    stream.on("end", () => done());
    stream.on("finish", () => done());
    stream.on("error", (e) => done(e));
    return () => {};
  }
  function pipeline(...streams) {
    const cb = typeof streams[streams.length - 1] === "function" ? streams.pop() : null;
    let last = streams[0];
    for (let i = 1; i < streams.length; i++) last = last.pipe(streams[i]);
    if (cb) finished(last, (e) => cb(e));
    return last;
  }
  Object.assign(Stream, {
    Stream, Readable, Writable, Duplex, Transform, PassThrough, finished, pipeline,
    promises: {
      pipeline: (...s) => new Promise((resolve, reject) => pipeline(...s, (e) => (e ? reject(e) : resolve()))),
      finished: (s) => new Promise((resolve, reject) => finished(s, (e) => (e ? reject(e) : resolve()))),
    },
  });
  Stream.Stream = Stream;

  // -------------------------------------------------------------------------
  // assert (Node's)

  class NodeAssertionError extends Error {
    constructor(options) {
      super(options.message);
      this.name = "AssertionError";
      this.code = "ERR_ASSERTION";
      this.actual = options.actual;
      this.expected = options.expected;
      this.operator = options.operator;
      this.generatedMessage = !options.userMessage;
    }
  }
  const fail = (actual, expected, message, operator, text) => {
    if (message instanceof Error) throw message;
    throw new NodeAssertionError({ message: message || text, actual, expected, operator, userMessage: !!message });
  };
  function nodeAssert(value, message) {
    if (!value) fail(value, true, message, "==", "The expression evaluated to a falsy value:\n\n  assert(" + inspect(value) + ")\n");
  }
  Object.assign(nodeAssert, {
    AssertionError: NodeAssertionError,
    ok: (v, m) => { if (!v) fail(v, true, m, "==", "The expression evaluated to a falsy value:\n\n  assert.ok(" + inspect(v) + ")\n"); },
    equal: (a, b, m) => { if (!(a == b || (a !== a && b !== b))) fail(a, b, m, "==", inspect(a) + " == " + inspect(b)); },
    notEqual: (a, b, m) => { if (a == b) fail(a, b, m, "!=", inspect(a) + " != " + inspect(b)); },
    strictEqual: (a, b, m) => { if (!Object.is(a, b)) fail(a, b, m, "strictEqual", "Expected values to be strictly equal:\n\n" + inspect(a) + " !== " + inspect(b) + "\n"); },
    notStrictEqual: (a, b, m) => { if (Object.is(a, b)) fail(a, b, m, "notStrictEqual", "Expected \"actual\" to be strictly unequal to: " + inspect(b)); },
    deepEqual: (a, b, m) => { if (!deepEqual(a, b, false)) fail(a, b, m, "deepEqual", "Expected values to be loosely deep-equal:\n\n" + inspect(a) + "\n\nshould loosely deep-equal\n\n" + inspect(b)); },
    deepStrictEqual: (a, b, m) => { if (!deepEqual(a, b, true)) fail(a, b, m, "deepStrictEqual", "Expected values to be strictly deep-equal:\n" + inspect(a) + "\n\nshould equal\n\n" + inspect(b)); },
    notDeepEqual: (a, b, m) => { if (deepEqual(a, b, false)) fail(a, b, m, "notDeepEqual", "Expected \"actual\" not to be loosely deep-equal to: " + inspect(b)); },
    notDeepStrictEqual: (a, b, m) => { if (deepEqual(a, b, true)) fail(a, b, m, "notDeepStrictEqual", "Expected \"actual\" not to be strictly deep-equal to: " + inspect(b)); },
    fail: (m) => fail(undefined, undefined, m, "fail", "Failed"),
    match: (s, re, m) => { if (!re.test(s)) fail(s, re, m, "match", "The input did not match the regular expression " + re + ". Input:\n\n" + inspect(s) + "\n"); },
    doesNotMatch: (s, re, m) => { if (re.test(s)) fail(s, re, m, "doesNotMatch", "The input was expected to not match the regular expression " + re); },
    throws(fn, expected, m) {
      let threw = false;
      let error;
      try { fn(); } catch (e) { threw = true; error = e; }
      if (!threw) fail(undefined, expected, typeof expected === "string" ? expected : m, "throws", "Missing expected exception.");
      if (typeof expected === "function" && expected.prototype !== undefined && !(error instanceof expected)) {
        if (Error.isPrototypeOf(expected) || expected === Error) throw error;
        if (expected(error) !== true) throw error;
      }
      if (expected instanceof RegExp && !expected.test(String(error && error.message !== undefined ? error.message : error))) fail(error, expected, m, "throws", "The error message does not match " + expected);
    },
    doesNotThrow(fn, m) { try { fn(); } catch (e) { fail(e, undefined, typeof m === "string" ? m : undefined, "doesNotThrow", "Got unwanted exception.\nActual message: \"" + (e && e.message) + "\""); } },
    async rejects(p, expected, m) {
      let threw = false;
      let error;
      try { await (typeof p === "function" ? p() : p); } catch (e) { threw = true; error = e; }
      if (!threw) fail(undefined, expected, m, "rejects", "Missing expected rejection.");
      if (expected instanceof RegExp && !expected.test(String(error && error.message))) fail(error, expected, m, "rejects", "The error message does not match " + expected);
    },
    async doesNotReject(p, m) { try { await (typeof p === "function" ? p() : p); } catch (e) { fail(e, undefined, m, "doesNotReject", "Got unwanted rejection.\nActual message: \"" + (e && e.message) + "\""); } },
    ifError: (e) => { if (e !== null && e !== undefined) throw e; },
  });
  nodeAssert.strict = Object.assign((v, m) => nodeAssert(v, m), nodeAssert, {
    equal: nodeAssert.strictEqual,
    notEqual: nodeAssert.notStrictEqual,
    deepEqual: nodeAssert.deepStrictEqual,
    notDeepEqual: nodeAssert.notDeepStrictEqual,
  });
  nodeAssert.strict.strict = nodeAssert.strict;

  // -------------------------------------------------------------------------
  // HTTP through the IDE's transport (its proxy, TLS and cookie jar):
  // bru.sendRequest, axios, fetch, http/https.

  // One exchange: `{method, url, headers: [[k, v]], body (bytes or null),
  // timeout (ms), maxRedirects}` → `{status, statusText, headers: [[k, v]],
  // body (Buffer), url, duration}`.
  function transport(req) {
    const arg = {
      method: String(req.method || "GET").toUpperCase(),
      url: String(req.url),
      headers: req.headers || [],
      body: req.body && req.body.length ? b64Encode(req.body, false) : null,
      timeout: req.timeout || 0,
      maxRedirects: req.maxRedirects === undefined ? 5 : req.maxRedirects,
    };
    const r = __host("send", arg);
    return {
      status: r.status,
      statusText: r.statusText,
      headers: r.headers,
      body: Buffer.from(b64Decode(r.body || "")),
      url: r.url,
      duration: r.duration,
    };
  }
  function networkError(e, config) {
    const message = String((e && e.message) || e);
    const err = new AxiosError(message, /timed out/i.test(message) ? "ECONNABORTED" : /resolve the host/i.test(message) ? "ENOTFOUND" : /connect/i.test(message) ? "ECONNREFUSED" : "ERR_NETWORK", config);
    return err;
  }

  // Event targets and abort signals.
  class EventTarget {
    constructor() { this._listeners = {}; }
    addEventListener(type, fn) { (this._listeners[type] = this._listeners[type] || []).push(fn); }
    removeEventListener(type, fn) { this._listeners[type] = (this._listeners[type] || []).filter((f) => f !== fn); }
    dispatchEvent(event) {
      for (const fn of (this._listeners[event.type] || []).slice()) (typeof fn === "function" ? fn : fn.handleEvent).call(this, event);
      const on = this["on" + event.type];
      if (typeof on === "function") on.call(this, event);
      return true;
    }
  }
  class Event {
    constructor(type, init) { this.type = type; Object.assign(this, init || {}); }
  }
  class AbortSignal extends EventTarget {
    constructor() { super(); this.aborted = false; this.reason = undefined; this.onabort = null; }
    throwIfAborted() { if (this.aborted) throw this.reason; }
    static abort(reason) { const c = new AbortController(); c.abort(reason); return c.signal; }
    static timeout(ms) { const c = new AbortController(); setTimeout(() => c.abort(abortError("The operation was aborted due to timeout", "TimeoutError")), ms); return c.signal; }
  }
  function abortError(message, name) {
    const e = new Error(message || "This operation was aborted");
    e.name = name || "AbortError";
    e.code = name === "TimeoutError" ? 23 : 20;
    return e;
  }
  class AbortController {
    constructor() { this.signal = new AbortSignal(); }
    abort(reason) {
      if (this.signal.aborted) return;
      this.signal.aborted = true;
      this.signal.reason = reason === undefined ? abortError() : reason;
      this.signal.dispatchEvent(new Event("abort"));
    }
  }
  if (typeof G.AbortController === "undefined") {
    define("AbortController", AbortController);
    define("AbortSignal", AbortSignal);
  }
  if (typeof G.EventTarget === "undefined") define("EventTarget", EventTarget);
  if (typeof G.Event === "undefined") define("Event", Event);

  class Blob {
    constructor(parts = [], options = {}) {
      this._bytes = concatBytes(parts.map((p) => (p instanceof Blob ? p._bytes : typeof p === "string" ? utf8Encode(p) : toBytes(p))));
      this.type = String(options.type || "").toLowerCase();
    }
    get size() { return this._bytes.length; }
    async text() { return utf8Decode(this._bytes); }
    async arrayBuffer() { return this._bytes.slice().buffer; }
    slice(start, end, type) { const b = new Blob([], { type }); b._bytes = this._bytes.slice(start, end); return b; }
  }
  class FormData {
    constructor() { this._parts = []; }
    append(name, value, filename) { this._parts.push([String(name), value, filename]); }
    set(name, value, filename) { this.delete(name); this.append(name, value, filename); }
    get(name) { const p = this._parts.find(([n]) => n === name); return p ? p[1] : null; }
    getAll(name) { return this._parts.filter(([n]) => n === name).map((p) => p[1]); }
    has(name) { return this._parts.some(([n]) => n === name); }
    delete(name) { this._parts = this._parts.filter(([n]) => n !== name); }
    entries() { return this._parts.map(([n, v]) => [n, v])[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
    forEach(fn) { for (const [n, v] of this._parts) fn(v, n, this); }
    // The multipart body and its boundary.
    _encode() {
      const boundary = "----PhpIdeFormBoundary" + hexEncode(native.random(12));
      const chunks = [];
      for (const [name, value, filename] of this._parts) {
        let head = "--" + boundary + "\r\nContent-Disposition: form-data; name=\"" + name.replace(/"/g, "%22") + "\"";
        let bytes;
        if (value instanceof Blob) {
          head += "; filename=\"" + String(filename || value.name || "blob").replace(/"/g, "%22") + "\"\r\nContent-Type: " + (value.type || "application/octet-stream");
          bytes = value._bytes;
        } else if (ArrayBuffer.isView(value)) {
          head += "; filename=\"" + String(filename || "file").replace(/"/g, "%22") + "\"\r\nContent-Type: application/octet-stream";
          bytes = toBytes(value);
        } else {
          bytes = utf8Encode(String(value));
        }
        chunks.push(utf8Encode(head + "\r\n\r\n"), bytes, utf8Encode("\r\n"));
      }
      chunks.push(utf8Encode("--" + boundary + "--\r\n"));
      return { body: concatBytes(chunks), type: "multipart/form-data; boundary=" + boundary };
    }
  }
  if (typeof G.Blob === "undefined") define("Blob", Blob);
  if (typeof G.FormData === "undefined") define("FormData", FormData);

  class Headers {
    constructor(init) {
      this._list = [];
      if (init instanceof Headers) this._list = init._list.map((p) => p.slice());
      else if (Array.isArray(init)) for (const [k, v] of init) this.append(k, v);
      else if (init && typeof init === "object") for (const k of Object.keys(init)) {
        const v = init[k];
        if (Array.isArray(v)) for (const x of v) this.append(k, x);
        else if (v !== undefined && v !== null) this.append(k, v);
      }
    }
    append(k, v) { this._list.push([String(k).toLowerCase(), String(v)]); }
    set(k, v) { this.delete(k); this.append(k, v); }
    get(k) {
      const values = this._list.filter(([n]) => n === String(k).toLowerCase()).map((p) => p[1]);
      return values.length ? values.join(", ") : null;
    }
    getSetCookie() { return this._list.filter(([n]) => n === "set-cookie").map((p) => p[1]); }
    has(k) { return this._list.some(([n]) => n === String(k).toLowerCase()); }
    delete(k) { this._list = this._list.filter(([n]) => n !== String(k).toLowerCase()); }
    forEach(fn, self) { for (const [k] of this._names()) fn.call(self, this.get(k), k, this); }
    _names() { const seen = []; for (const [k] of this._list) if (!seen.includes(k)) seen.push(k); return seen.sort().map((k) => [k]); }
    keys() { return this._names().map((p) => p[0])[Symbol.iterator](); }
    values() { return this._names().map(([k]) => this.get(k))[Symbol.iterator](); }
    entries() { return this._names().map(([k]) => [k, this.get(k)])[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
    raw() { const out = {}; for (const [k, v] of this._list) (out[k] = out[k] || []).push(v); return out; }
  }

  // A body (string, bytes, URLSearchParams, FormData, Blob) as bytes and
  // the Content-Type it implies.
  function bodyBytes(body) {
    if (body === undefined || body === null) return { bytes: null, type: null };
    if (typeof body === "string") return { bytes: utf8Encode(body), type: "text/plain;charset=UTF-8" };
    if (body instanceof URLSearchParams) return { bytes: utf8Encode(body.toString()), type: "application/x-www-form-urlencoded;charset=UTF-8" };
    if (body instanceof FormData) { const e = body._encode(); return { bytes: e.body, type: e.type }; }
    if (body instanceof Blob) return { bytes: body._bytes, type: body.type || null };
    if (ArrayBuffer.isView(body) || body instanceof ArrayBuffer) return { bytes: toBytes(body), type: null };
    if (body instanceof Readable && Array.isArray(body._buffer)) return { bytes: concatBytes(body._buffer.map((c) => toBytes(c))), type: null };
    return { bytes: utf8Encode(String(body)), type: "text/plain;charset=UTF-8" };
  }

  class Response {
    constructor(body, init = {}) {
      const b = bodyBytes(body);
      this._bytes = b.bytes || new Uint8Array(0);
      this.status = init.status === undefined ? 200 : init.status;
      this.statusText = init.statusText || "";
      this.headers = new Headers(init.headers);
      if (b.type && !this.headers.has("content-type")) this.headers.set("content-type", b.type);
      this.url = init.url || "";
      this.redirected = !!init.redirected;
      this.type = "basic";
      this.bodyUsed = false;
    }
    get ok() { return this.status >= 200 && this.status < 300; }
    // A Node stream that also reads as a WHATWG one (getReader).
    get body() {
      const bytes = this._bytes;
      const r = new Readable({ read() {} });
      r.push(Buffer.from(bytes));
      r.push(null);
      let given = false;
      r.getReader = () => ({
        read: async () => (given ? { done: true, value: undefined } : ((given = true), { done: false, value: Uint8Array.from(bytes) })),
        releaseLock() {},
        cancel: async () => {},
        closed: Promise.resolve(),
      });
      return r;
    }
    _use() {
      if (this.bodyUsed) throw new TypeError("Body is unusable: Body has already been read");
      this.bodyUsed = true;
      return this._bytes;
    }
    async text() { return utf8Decode(this._use()); }
    async json() { return JSON.parse(utf8Decode(this._use())); }
    async arrayBuffer() { return this._use().slice().buffer; }
    async buffer() { return Buffer.from(this._use()); }
    async blob() { return new Blob([this._use()], { type: this.headers.get("content-type") || "" }); }
    clone() {
      const r = new Response(null, { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url, redirected: this.redirected });
      r._bytes = this._bytes;
      return r;
    }
    static json(data, init = {}) {
      const r = new Response(JSON.stringify(data), init);
      r.headers.set("content-type", "application/json");
      return r;
    }
    static error() { return new Response(null, { status: 0 }); }
    static redirect(url, status = 302) { return new Response(null, { status, headers: { location: url } }); }
  }

  class Request {
    constructor(input, init = {}) {
      const from = input instanceof Request ? input : null;
      this.url = from ? from.url : String(input instanceof URL ? input.href : input);
      this.method = String(init.method || (from && from.method) || "GET").toUpperCase();
      this.headers = new Headers(init.headers || (from && from.headers));
      this._body = init.body !== undefined ? init.body : from ? from._body : null;
      this.redirect = init.redirect || (from && from.redirect) || "follow";
      this.signal = init.signal || (from && from.signal) || null;
    }
    clone() { return new Request(this); }
    async text() { const b = bodyBytes(this._body); return b.bytes ? utf8Decode(b.bytes) : ""; }
    async json() { return JSON.parse(await this.text()); }
  }

  function fetch(input, init = {}) {
    return new Promise((resolve, reject) => {
      const request = new Request(input, init);
      if (request.signal && request.signal.aborted) {
        reject(request.signal.reason || abortError());
        return;
      }
      const body = bodyBytes(request._body);
      if (body.type && !request.headers.has("content-type")) request.headers.set("content-type", body.type);
      let r;
      try {
        r = transport({
          method: request.method,
          url: request.url,
          headers: request.headers._list,
          body: body.bytes,
          timeout: init.timeout || 0,
          maxRedirects: request.redirect === "follow" ? (init.follow === undefined ? 20 : init.follow) : 0,
        });
      } catch (e) {
        const err = new TypeError("fetch failed");
        err.cause = new Error(String((e && e.message) || e));
        reject(err);
        return;
      }
      if (request.redirect === "error" && r.status >= 300 && r.status < 400) {
        reject(new TypeError("fetch failed: redirect mode is set to error"));
        return;
      }
      const response = new Response(null, { status: r.status, statusText: r.statusText, headers: r.headers, url: r.url, redirected: r.url !== request.url });
      response._bytes = r.body;
      resolve(response);
    });
  }
  define("fetch", fetch);
  define("Headers", Headers);
  define("Request", Request);
  define("Response", Response);

  const nodeFetch = Object.assign((input, init) => fetch(input, init), {
    default: null,
    Headers,
    Request,
    Response,
    FetchError: class FetchError extends Error {},
    AbortError: class AbortError extends Error {},
    isRedirect: (code) => [301, 302, 303, 307, 308].includes(code),
  });
  nodeFetch.default = nodeFetch;

  // http / https: request() and get() with the IncomingMessage events.
  function httpModule(defaultProtocol) {
    function request(urlOrOptions, optionsOrCb, maybeCb) {
      let options = {};
      let cb = maybeCb;
      if (typeof urlOrOptions === "string" || urlOrOptions instanceof URL) {
        const u = new URL(String(urlOrOptions));
        options = { protocol: u.protocol, hostname: u.hostname, port: u.port, path: u.pathname + u.search, auth: u.username ? decodeURIComponent(u.username) + ":" + decodeURIComponent(u.password) : undefined };
        if (typeof optionsOrCb === "function") cb = optionsOrCb;
        else Object.assign(options, optionsOrCb || {});
      } else {
        options = Object.assign({}, urlOrOptions);
        if (typeof optionsOrCb === "function") cb = optionsOrCb;
      }
      const req = new Writable();
      const headers = new Headers(options.headers || {});
      const chunks = [];
      let timeout = options.timeout || 0;
      req.method = String(options.method || "GET").toUpperCase();
      req.path = options.path || "/";
      req.setHeader = (k, v) => headers.set(k, Array.isArray(v) ? v.join(", ") : v);
      req.getHeader = (k) => headers.get(k);
      req.removeHeader = (k) => headers.delete(k);
      req.setTimeout = (ms, fn) => { timeout = ms; if (fn) req.once("timeout", fn); return req; };
      req.setNoDelay = () => {};
      req.setSocketKeepAlive = () => {};
      req.flushHeaders = () => {};
      req.abort = () => { req.aborted = true; };
      req._write = (chunk, encoding, done) => { chunks.push(toBytes(chunk)); done(); };
      req._final = (done) => {
        done();
        if (req.aborted) return;
        queueMicrotask(() => {
          const protocol = options.protocol || defaultProtocol;
          const host = options.hostname || (options.host || "localhost").replace(/:\d+$/, "");
          const port = options.port ? ":" + options.port : "";
          const url = protocol + "//" + (host.includes(":") && !host.startsWith("[") ? "[" + host + "]" : host) + port + req.path;
          if (options.auth && !headers.has("authorization")) headers.set("authorization", "Basic " + Buffer.from(options.auth).toString("base64"));
          let r;
          try {
            r = transport({ method: req.method, url, headers: headers._list, body: concatBytes(chunks), timeout, maxRedirects: 0 });
          } catch (e) {
            const err = new Error(String((e && e.message) || e));
            err.code = /timed out/i.test(err.message) ? "ETIMEDOUT" : "ECONNREFUSED";
            req.emit("error", err);
            return;
          }
          const res = new Readable({ read() {} });
          res.statusCode = r.status;
          res.statusMessage = r.statusText;
          res.httpVersion = "1.1";
          res.headers = {};
          res.rawHeaders = [];
          for (const [k, v] of r.headers) {
            const name = k.toLowerCase();
            // The transport has decoded the body already.
            if (name === "content-encoding" || name === "content-length") continue;
            res.rawHeaders.push(k, v);
            if (name === "set-cookie") (res.headers[name] = res.headers[name] || []).push(v);
            else res.headers[name] = res.headers[name] === undefined ? v : res.headers[name] + ", " + v;
          }
          res.url = "";
          res.socket = { remoteAddress: "", encrypted: protocol === "https:" };
          res.push(r.body);
          res.push(null);
          if (cb) req.once("response", cb);
          req.emit("response", res);
        });
      };
      return req;
    }
    const get = (...args) => { const req = request(...args); req.end(); return req; };
    class Agent { constructor(options) { this.options = options || {}; } destroy() {} }
    return {
      request,
      get,
      Agent,
      globalAgent: new Agent(),
      STATUS_CODES: { 200: "OK", 201: "Created", 204: "No Content", 301: "Moved Permanently", 302: "Found", 304: "Not Modified", 400: "Bad Request", 401: "Unauthorized", 403: "Forbidden", 404: "Not Found", 409: "Conflict", 422: "Unprocessable Entity", 429: "Too Many Requests", 500: "Internal Server Error", 502: "Bad Gateway", 503: "Service Unavailable" },
      METHODS: ["DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT"],
      createServer: () => { throw new Error("http.createServer is not available in scripts"); },
    };
  }

  // -------------------------------------------------------------------------
  // axios (the API Bruno's scripts use, on the IDE's transport)

  class AxiosError extends Error {
    constructor(message, code, config, request, response) {
      super(message);
      this.name = "AxiosError";
      this.isAxiosError = true;
      if (code) this.code = code;
      this.config = config;
      this.request = request;
      if (response) {
        this.response = response;
        this.status = response.status;
      }
    }
    toJSON() {
      return { message: this.message, name: this.name, code: this.code, status: this.status, config: this.config };
    }
  }
  for (const code of ["ERR_BAD_OPTION_VALUE", "ERR_BAD_OPTION", "ECONNABORTED", "ETIMEDOUT", "ERR_NETWORK", "ERR_FR_TOO_MANY_REDIRECTS", "ERR_DEPRECATED", "ERR_BAD_RESPONSE", "ERR_BAD_REQUEST", "ERR_CANCELED", "ERR_NOT_SUPPORT", "ERR_INVALID_URL"]) {
    AxiosError[code] = code;
  }
  class CanceledError extends AxiosError {
    constructor(message, config, request) {
      super(message === undefined || message === null ? "canceled" : message, "ERR_CANCELED", config, request);
      this.name = "CanceledError";
      this.__CANCEL__ = true;
    }
  }
  class CancelToken {
    constructor(executor) {
      let resolve;
      this.promise = new Promise((r) => { resolve = r; });
      executor((message) => {
        if (this.reason) return;
        this.reason = new CanceledError(message);
        resolve(this.reason);
      });
    }
    throwIfRequested() { if (this.reason) throw this.reason; }
    static source() {
      let cancel;
      const token = new CancelToken((c) => { cancel = c; });
      return { token, cancel };
    }
  }

  // Headers as a plain object, keys as given (lower case in responses).
  class AxiosHeaders {
    constructor(init) { if (init) AxiosHeaders._assign(this, init); }
    static _assign(target, source) {
      if (source instanceof Headers) { for (const [k, v] of source) target[k] = v; return target; }
      for (const k of Object.keys(source)) {
        const v = source[k];
        if (v === undefined || v === null || typeof v === "function") continue;
        const existing = Object.keys(target).find((x) => x.toLowerCase() === k.toLowerCase());
        if (existing) delete target[existing];
        target[k] = v;
      }
      return target;
    }
    static from(h) { return new AxiosHeaders(h); }
    set(k, v) { if (typeof k === "object") AxiosHeaders._assign(this, k); else AxiosHeaders._assign(this, { [k]: v }); return this; }
    get(k) { const key = Object.keys(this).find((x) => x.toLowerCase() === String(k).toLowerCase()); return key ? this[key] : undefined; }
    has(k) { return this.get(k) !== undefined; }
    delete(k) { const key = Object.keys(this).find((x) => x.toLowerCase() === String(k).toLowerCase()); if (key) delete this[key]; return !!key; }
    toJSON() { return Object.assign({}, this); }
    setContentType(v) { return this.set("Content-Type", v); }
    getContentType() { return this.get("Content-Type"); }
    setAuthorization(v) { return this.set("Authorization", v); }
    getAuthorization() { return this.get("Authorization"); }
    getSetCookie() { const v = this.get("set-cookie"); return v === undefined ? [] : [].concat(v); }
  }

  const METHODS_NO_DATA = ["get", "delete", "head", "options"];
  const METHODS_DATA = ["post", "put", "patch", "postForm", "putForm", "patchForm"];
  const isPlainObject = (v) => v !== null && typeof v === "object" && (Object.getPrototypeOf(v) === Object.prototype || Object.getPrototypeOf(v) === null);

  function axiosParams(params, serializer) {
    if (!params) return "";
    if (typeof serializer === "function") return serializer(params);
    if (serializer && typeof serializer.serialize === "function") return serializer.serialize(params);
    if (params instanceof URLSearchParams) return params.toString();
    const e = (v) => encodeURIComponent(v).replace(/%3A/gi, ":").replace(/%24/g, "$").replace(/%2C/gi, ",").replace(/%20/g, "+").replace(/%5B/gi, "[").replace(/%5D/gi, "]");
    const parts = [];
    for (const key of Object.keys(params)) {
      let v = params[key];
      if (v === null || v === undefined) continue;
      const array = Array.isArray(v);
      for (let item of array ? v : [v]) {
        if (item instanceof Date) item = item.toISOString();
        else if (item !== null && typeof item === "object") item = JSON.stringify(item);
        parts.push(e(array ? key + "[]" : key) + "=" + e(item));
      }
    }
    return parts.join("&");
  }

  function mergeConfig(a, b) {
    const out = Object.assign({}, a, b);
    out.headers = AxiosHeaders._assign(AxiosHeaders._assign(new AxiosHeaders(), flatHeaders(a && a.headers, b && b.method)), flatHeaders(b && b.headers, b && b.method));
    return out;
  }
  // Defaults' `common` and per-method headers flattened.
  function flatHeaders(h, method) {
    if (!h) return {};
    const out = {};
    const m = String(method || "get").toLowerCase();
    if (h.common && typeof h.common === "object") Object.assign(out, h.common);
    if (h[m] && typeof h[m] === "object") Object.assign(out, h[m]);
    for (const k of Object.keys(h)) {
      if (["common", "get", "post", "put", "patch", "delete", "head", "options"].includes(k)) continue;
      if (typeof h[k] !== "object" || h[k] === null) out[k] = h[k];
      else if (Array.isArray(h[k])) out[k] = h[k].join(", ");
    }
    return out;
  }

  function buildFullPath(baseURL, url) {
    if (baseURL && !/^([a-z][a-z\d+\-.]*:)?\/\//i.test(url || "")) {
      return url ? baseURL.replace(/\/?\/$/, "") + "/" + url.replace(/^\/+/, "") : baseURL;
    }
    return url;
  }

  function dispatch(config) {
    const headers = AxiosHeaders._assign(new AxiosHeaders(), flatHeaders(config.headers, config.method));
    let data = config.data;
    const transforms = [].concat(config.transformRequest || []).filter((f) => typeof f === "function");
    if (transforms.length) for (const t of transforms) data = t.call(config, data, headers);
    let bytes = null;
    const has = (k) => headers.get(k) !== undefined;
    if (data !== undefined && data !== null) {
      if (data instanceof FormData) {
        const enc = data._encode();
        bytes = enc.body;
        headers.set("Content-Type", enc.type);
      } else if (data instanceof URLSearchParams) {
        bytes = utf8Encode(data.toString());
        if (!has("content-type")) headers.set("Content-Type", "application/x-www-form-urlencoded;charset=utf-8");
      } else if (ArrayBuffer.isView(data) || data instanceof ArrayBuffer) {
        bytes = toBytes(data);
      } else if (data instanceof Blob) {
        bytes = data._bytes;
        if (!has("content-type") && data.type) headers.set("Content-Type", data.type);
      } else if (typeof data === "object") {
        const ct = String(headers.get("content-type") || "");
        if (/application\/x-www-form-urlencoded/.test(ct)) bytes = utf8Encode(axiosParams(data));
        else {
          bytes = utf8Encode(JSON.stringify(data));
          if (!has("content-type")) headers.set("Content-Type", "application/json");
        }
      } else {
        bytes = utf8Encode(String(data));
      }
    }
    if (config.auth) {
      const auth = (config.auth.username || "") + ":" + (config.auth.password || "");
      headers.set("Authorization", "Basic " + Buffer.from(auth, "utf8").toString("base64"));
    }
    if (!has("accept")) headers.set("Accept", "application/json, text/plain, */*");
    let url = buildFullPath(config.baseURL, config.url || "");
    const query = axiosParams(config.params, config.paramsSerializer);
    if (query) {
      const hash = url.indexOf("#");
      if (hash >= 0) url = url.slice(0, hash);
      url += (url.includes("?") ? "&" : "?") + query;
    }
    const request = { method: String(config.method || "get").toUpperCase(), url, headers: Object.assign({}, headers) };
    if (config.cancelToken) config.cancelToken.throwIfRequested();
    if (config.signal && config.signal.aborted) throw new CanceledError(null, config, request);
    let r;
    try {
      r = transport({
        method: request.method,
        url,
        headers: Object.keys(headers).filter((k) => typeof headers[k] !== "function").map((k) => [k, String(headers[k])]),
        body: bytes,
        timeout: config.timeout || 0,
        maxRedirects: config.maxRedirects === undefined ? 5 : config.maxRedirects,
      });
    } catch (e) {
      throw networkError(e, config);
    }
    const resHeaders = new AxiosHeaders();
    for (const [k, v] of r.headers) {
      const name = k.toLowerCase();
      if (name === "set-cookie") resHeaders[name] = (resHeaders[name] || []).concat(v);
      else resHeaders[name] = resHeaders[name] === undefined ? v : resHeaders[name] + ", " + v;
    }
    let body;
    const type = config.responseType || "json";
    if (type === "arraybuffer" || type === "blob") body = r.body;
    else if (type === "stream") {
      body = new Readable({ read() {} });
      body.push(r.body);
      body.push(null);
    } else {
      body = r.body.toString(config.responseEncoding || "utf8");
      if (type === "json" && body.length) {
        const transforms = [].concat(config.transformResponse || []).filter((f) => typeof f === "function");
        if (transforms.length) {
          for (const t of transforms) body = t.call(config, body, resHeaders, r.status);
        } else {
          try { body = JSON.parse(body); } catch (e) {
            if (config.transitional && config.transitional.silentJSONParsing === false) throw new AxiosError(e.message, "ERR_BAD_RESPONSE", config, request);
          }
        }
      }
    }
    const response = {
      data: body,
      status: r.status,
      statusText: r.statusText,
      headers: resHeaders,
      config,
      request: Object.assign(request, { res: { responseUrl: r.url }, path: url }),
      duration: r.duration,
    };
    const validate = config.validateStatus === undefined ? (s) => s >= 200 && s < 300 : config.validateStatus;
    if (!validate || validate(r.status)) return response;
    throw new AxiosError("Request failed with status code " + r.status, r.status >= 500 ? "ERR_BAD_RESPONSE" : "ERR_BAD_REQUEST", config, request, response);
  }

  class InterceptorManager {
    constructor() { this.handlers = []; }
    use(fulfilled, rejected, options) { this.handlers.push({ fulfilled, rejected, synchronous: !!(options && options.synchronous), runWhen: options && options.runWhen }); return this.handlers.length - 1; }
    eject(id) { if (this.handlers[id]) this.handlers[id] = null; }
    clear() { this.handlers = []; }
    forEach(fn) { for (const h of this.handlers) if (h) fn(h); }
  }

  const axiosDefaults = {
    headers: { common: { Accept: "application/json, text/plain, */*" }, get: {}, post: {}, put: {}, patch: {}, delete: {}, head: {}, options: {} },
    timeout: 0,
    maxRedirects: 5,
    maxContentLength: -1,
    maxBodyLength: -1,
    responseType: "json",
    responseEncoding: "utf8",
    xsrfCookieName: "XSRF-TOKEN",
    xsrfHeaderName: "X-XSRF-TOKEN",
    validateStatus: (s) => s >= 200 && s < 300,
    transitional: { silentJSONParsing: true, forcedJSONParsing: true, clarifyTimeoutError: false },
  };

  function createAxios(instanceDefaults) {
    const defaults = instanceDefaults;
    const interceptors = { request: new InterceptorManager(), response: new InterceptorManager() };
    function request(configOrUrl, config) {
      let cfg = typeof configOrUrl === "string" ? Object.assign({}, config, { url: configOrUrl }) : Object.assign({}, configOrUrl);
      const merged = Object.assign({}, defaults, cfg);
      merged.headers = Object.assign({}, flatHeaders(defaults.headers, cfg.method), flatHeaders(cfg.headers, cfg.method));
      merged.method = String(merged.method || "get").toLowerCase();
      let chain = Promise.resolve(merged);
      const req = [];
      interceptors.request.forEach((h) => req.unshift(h));
      for (const h of req) chain = chain.then(h.fulfilled ? (c) => h.fulfilled(c) || c : (c) => c, h.rejected);
      chain = chain.then((c) => dispatch(c));
      interceptors.response.forEach((h) => { chain = chain.then(h.fulfilled, h.rejected); });
      return chain;
    }
    const instance = (configOrUrl, config) => request(configOrUrl, config);
    instance.request = request;
    for (const m of METHODS_NO_DATA) instance[m] = (url, config) => request(Object.assign({}, config, { url, method: m }));
    for (const m of METHODS_DATA) {
      const method = m.replace(/Form$/, "");
      instance[m] = (url, data, config) => {
        if (m.endsWith("Form")) {
          const fd = data instanceof FormData ? data : Object.entries(data || {}).reduce((f, [k, v]) => (f.append(k, v), f), new FormData());
          return request(Object.assign({}, config, { url, method, data: fd }));
        }
        return request(Object.assign({}, config, { url, method, data }));
      };
    }
    instance.defaults = defaults;
    instance.interceptors = interceptors;
    instance.getUri = (config) => {
      const c = Object.assign({}, defaults, config);
      const q = axiosParams(c.params, c.paramsSerializer);
      const u = buildFullPath(c.baseURL, c.url || "");
      return q ? u + (u.includes("?") ? "&" : "?") + q : u;
    };
    instance.create = (config) => {
      const d = Object.assign({}, defaults, config);
      d.headers = Object.assign({}, defaults.headers, config && config.headers);
      for (const k of ["common", "get", "post", "put", "patch", "delete", "head", "options"]) {
        d.headers[k] = Object.assign({}, defaults.headers && defaults.headers[k], config && config.headers && config.headers[k]);
      }
      return createAxios(d);
    };
    return instance;
  }
  const axios = createAxios(axiosDefaults);
  Object.assign(axios, {
    Axios: function Axios(config) { return createAxios(Object.assign({}, axiosDefaults, config)); },
    AxiosError,
    AxiosHeaders,
    CanceledError,
    Cancel: CanceledError,
    CancelToken,
    isCancel: (v) => !!(v && v.__CANCEL__),
    isAxiosError: (v) => !!(v && v.isAxiosError),
    all: (list) => Promise.all(list),
    spread: (fn) => (arr) => fn.apply(null, arr),
    mergeConfig,
    toFormData: (obj) => Object.entries(obj || {}).reduce((f, [k, v]) => (f.append(k, v), f), new FormData()),
    formToJSON: (fd) => Object.fromEntries(fd.entries()),
    getAdapter: () => dispatch,
    HttpStatusCode: { Ok: 200, Created: 201, Accepted: 202, NoContent: 204, MovedPermanently: 301, Found: 302, NotModified: 304, BadRequest: 400, Unauthorized: 401, Forbidden: 403, NotFound: 404, Conflict: 409, UnprocessableEntity: 422, TooManyRequests: 429, InternalServerError: 500, BadGateway: 502, ServiceUnavailable: 503 },
    VERSION: "1.7.9-ide",
  });
  axios.default = axios;

  // -------------------------------------------------------------------------
  // The host (Rust): JSON in, JSON out.

  function __host(op, arg) {
    return JSON.parse(native.host(op, JSON.stringify(arg === undefined ? null : arg)));
  }

  // structuredClone (not in QuickJS).
  function structuredClone(value, seen = new Map()) {
    if (value === null || typeof value !== "object") {
      if (typeof value === "function" || typeof value === "symbol") {
        const e = new Error(String(value) + " could not be cloned.");
        e.name = "DataCloneError";
        throw e;
      }
      return value;
    }
    if (seen.has(value)) return seen.get(value);
    let out;
    if (value instanceof Date) out = new Date(value.getTime());
    else if (value instanceof RegExp) out = new RegExp(value.source, value.flags);
    else if (value instanceof Map) { out = new Map(); seen.set(value, out); for (const [k, v] of value) out.set(structuredClone(k, seen), structuredClone(v, seen)); return out; }
    else if (value instanceof Set) { out = new Set(); seen.set(value, out); for (const v of value) out.add(structuredClone(v, seen)); return out; }
    else if (ArrayBuffer.isView(value)) out = value.slice();
    else if (value instanceof ArrayBuffer) out = value.slice(0);
    else if (Array.isArray(value)) { out = []; seen.set(value, out); value.forEach((v, i) => { out[i] = structuredClone(v, seen); }); return out; }
    else { out = {}; seen.set(value, out); for (const k of Object.keys(value)) out[k] = structuredClone(value[k], seen); return out; }
    seen.set(value, out);
    return out;
  }
  if (typeof G.structuredClone === "undefined") define("structuredClone", (v) => structuredClone(v));

  // Modules that need what scripts do not have: they load, and say so when
  // used.
  const unavailable = (name) => new Proxy({}, {
    get(target, key) {
      if (key in target) return target[key];
      if (key === "__esModule" || key === "then" || typeof key === "symbol") return undefined;
      return () => {
        throw new Error(name + "." + String(key) + " is not available in the IDE's scripts (they run in QuickJS, without Node.js)");
      };
    },
  });

  class AsyncLocalStorage {
    constructor() { this._store = undefined; }
    getStore() { return this._store; }
    run(store, fn, ...args) {
      const prev = this._store;
      this._store = store;
      try { return fn(...args); } finally { this._store = prev; }
    }
    enterWith(store) { this._store = store; }
    disable() { this._store = undefined; }
  }

  const punycode = {
    toASCII: (d) => native.domainToAscii(String(d)),
    toUnicode: (d) => String(d),
    ucs2: { decode: (s) => Array.from(String(s), (c) => c.codePointAt(0)), encode: (a) => String.fromCodePoint(...a) },
    version: "2.1.0",
  };

  const http = httpModule("http:");
  const https = httpModule("https:");
  const builtins = {
    assert: () => nodeAssert,
    "assert/strict": () => nodeAssert.strict,
    async_hooks: () => ({ AsyncLocalStorage, AsyncResource: class AsyncResource { runInAsyncScope(fn, self, ...args) { return fn.apply(self, args); } }, createHook: () => ({ enable() { return this; }, disable() { return this; } }), executionAsyncId: () => 0 }),
    buffer: () => ({ Buffer, SlowBuffer: Buffer, kMaxLength, constants: { MAX_LENGTH: kMaxLength, MAX_STRING_LENGTH: 0x3fffffe7 }, Blob, atob: G.atob, btoa: G.btoa, isUtf8: () => true, transcode: unavailable("buffer").transcode }),
    child_process: () => unavailable("child_process"),
    cluster: () => Object.assign(unavailable("cluster"), { isMaster: true, isPrimary: true, isWorker: false }),
    constants: () => ({}),
    dgram: () => unavailable("dgram"),
    diagnostics_channel: () => ({ channel: () => ({ hasSubscribers: false, publish() {}, subscribe() {}, unsubscribe() {} }), hasSubscribers: () => false, subscribe() {}, unsubscribe() {} }),
    domain: () => unavailable("domain"),
    http2: () => Object.assign(unavailable("http2"), { constants: {} }),
    inspector: () => unavailable("inspector"),
    readline: () => unavailable("readline"),
    repl: () => unavailable("repl"),
    v8: () => unavailable("v8"),
    crypto: () => crypto,
    dns: () => unavailable("dns"),
    events: () => EventEmitter,
    fs: () => fs,
    "fs/promises": () => promises,
    http: () => http,
    https: () => https,
    net: () => Object.assign(unavailable("net"), { isIP: (s) => (/^\d+\.\d+\.\d+\.\d+$/.test(s) ? 4 : /:/.test(s) ? 6 : 0) }),
    os: () => os,
    path: () => path,
    "path/posix": () => path,
    perf_hooks: () => ({ performance: G.performance }),
    process: () => process,
    punycode: () => punycode,
    querystring: () => querystring,
    stream: () => Stream,
    "stream/promises": () => Stream.promises,
    string_decoder: () => ({ StringDecoder }),
    timers: () => timers,
    "timers/promises": () => timers.promises,
    tls: () => unavailable("tls"),
    tty: () => ({ isatty: () => false }),
    url: () => urlModule,
    util: () => util,
    "util/types": () => types,
    vm: () => unavailable("vm"),
    worker_threads: () => Object.assign(unavailable("worker_threads"), { isMainThread: true, parentPort: null }),
    zlib: () => unavailable("zlib"),
    // The IDE's own.
    chai: () => __chai,
    axios: () => axios,
    "node-fetch": () => nodeFetch,
  };
  const builtinCache = Object.create(null);
  function builtin(name) {
    if (!(name in builtinCache)) {
      const make = builtins[name];
      if (!make) throw new Error("No such built-in module: " + name);
      builtinCache[name] = make();
    }
    return builtinCache[name];
  }

  // -------------------------------------------------------------------------
  // CommonJS (and ES modules through QuickJS's loader)

  const moduleCache = Object.create(null);
  const esmCache = Object.create(null);

  function Module(id, parent) {
    this.id = id;
    this.filename = id;
    this.path = path.dirname(id);
    this.exports = {};
    this.loaded = false;
    this.children = [];
    this.parent = parent || null;
    this.paths = [];
    if (parent && parent.children) parent.children.push(this);
  }
  Module.builtinModules = Object.keys(builtins).filter((n) => !["chai", "axios", "node-fetch"].includes(n));
  Module.isBuiltin = (n) => Module.builtinModules.includes(String(n).replace(/^node:/, ""));
  Module.createRequire = (file) => makeRequire(path.dirname(String(file instanceof URL ? urlModule.fileURLToPath(file) : file)), null, false);
  Module._cache = moduleCache;
  Module.Module = Module;
  builtins.module = () => Module;

  function notFound(e, request) {
    const err = new Error(String((e && e.message) || e));
    err.code = /Cannot find module/.test(err.message) ? "MODULE_NOT_FOUND" : "ERR_REQUIRE_FAILED";
    err.requireStack = [];
    return err;
  }

  function resolve(request, dir, restricted) {
    try {
      return JSON.parse(native.resolve(String(request), dir, !!restricted));
    } catch (e) {
      throw notFound(e, request);
    }
  }

  function load(r, parent) {
    if (r.kind === "builtin") return builtin(r.path);
    if (r.kind === "esm") {
      if (!(r.path in esmCache)) esmCache[r.path] = native.importEsm(r.path);
      return esmCache[r.path];
    }
    const cached = moduleCache[r.path];
    if (cached) return cached.exports;
    const m = new Module(r.path, parent);
    moduleCache[r.path] = m;
    try {
      const source = native.read(r.path);
      if (r.kind === "json") {
        try {
          m.exports = JSON.parse(source.replace(/^﻿/, ""));
        } catch (e) {
          throw new SyntaxError(r.path + ": " + e.message);
        }
      } else {
        const fn = native.compile(source.replace(/^#!.*/, ""), r.path);
        const dir = path.dirname(r.path);
        fn.call(m.exports, m.exports, makeRequire(dir, m, false), m, r.path, dir);
      }
      m.loaded = true;
    } catch (e) {
      delete moduleCache[r.path];
      throw e;
    }
    return m.exports;
  }

  // `require` for a module in `dir`; a script's (`restricted`) may load
  // files only from the collection's folders, as Bruno's.
  function makeRequire(dir, parent, restricted) {
    const req = function require(request) {
      if (typeof request !== "string" || request === "") {
        throw new TypeError("The \"id\" argument must be a non-empty string");
      }
      return load(resolve(request, dir, restricted), parent);
    };
    req.resolve = (request) => {
      const r = resolve(request, dir, restricted);
      return r.kind === "builtin" ? (Module.builtinModules.includes(r.path) ? r.path : r.path) : r.path;
    };
    req.resolve.paths = (request) => (Module.isBuiltin(request) ? null : dir.split("/").map((_, i, parts) => parts.slice(0, parts.length - i).join("/") + "/node_modules"));
    req.cache = moduleCache;
    req.main = undefined;
    req.extensions = { ".js": null, ".json": null, ".cjs": null };
    return req;
  }

  // ES modules: QuickJS's loader asks for the source of a CommonJS file or
  // a built-in imported from an ES module (script.rs), made here from its
  // exports.
  const IDENT = /^[A-Za-z_$][\w$]*$/;
  const RESERVED = new Set("break case catch class const continue debugger default delete do else enum export extends false finally for function if import in instanceof new null return super switch this throw true try typeof var void while with yield let static implements interface package private protected public await".split(" "));
  define("__ideEsmValue", (kind, p) => load({ kind, path: p }, null));
  define("__ideEsmSource", (kind, p) => {
    const value = load({ kind, path: p }, null);
    const key = JSON.stringify(kind) + ", " + JSON.stringify(p);
    let src = "const m = globalThis.__ideEsmValue(" + key + ");\nexport default m;\n";
    if (value !== null && (typeof value === "object" || typeof value === "function")) {
      for (const name of Object.keys(value)) {
        if (name !== "default" && IDENT.test(name) && !RESERVED.has(name)) {
          src += "export const " + name + " = m[" + JSON.stringify(name) + "];\n";
        }
      }
    }
    return src;
  });

  define("require", makeRequire(cwd, null, true));
  define("__ideRequireFrom", (dir) => makeRequire(dir, null, true));
  define("__ideHost", __host);
  define("__ideAxios", axios);
})(__native);
delete globalThis.__native;
