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
  // The digests (script_node.rs `hash`), by Node's names.
  const HASHES = ["md5", "md5-sha1", "sha1", "sha224", "sha256", "sha384", "sha512", "sha512-224", "sha512-256", "sha3-224", "sha3-256", "sha3-384", "sha3-512", "shake128", "shake256", "keccak-224", "keccak-256", "keccak-384", "keccak-512", "blake2b512", "blake2s256", "ripemd", "ripemd160", "rmd160", "sm3"];
  const hashName = (name) => {
    const a = String(name).toLowerCase().replace(/^(rsa|ssl3)-/, "").replace(/withrsaencryption$/, "").replace(/^sha2-/, "sha").replace(/[-/]/g, "");
    return a === "ripemd" || a === "rmd160" ? "ripemd160" : a;
  };
  const KNOWN_HASHES = new Set(HASHES.map(hashName));
  const algo = (name) => {
    const a = hashName(name);
    if (!KNOWN_HASHES.has(a)) throw new Error("Digest method not supported");
    return a;
  };

  class Hash {
    constructor(alg, key, options) {
      this._alg = algo(alg);
      // SHAKE's output length (script_node.rs reads `shake256:64`).
      if (options && options.outputLength !== undefined && /^shake/.test(this._alg)) this._alg += ":" + (options.outputLength >>> 0);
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
    copy(options) {
      const h = new Hash(this._alg.split(":")[0], this._key, options || (this._alg.includes(":") ? { outputLength: Number(this._alg.split(":")[1]) } : undefined));
      h._chunks = this._chunks.slice();
      return h;
    }
    // Stream-like use (hash.write / end / read).
    write(data, enc) { this.update(data, enc); return true; }
    end(data, enc) { if (data !== undefined) this.update(data, enc); this._result = this.digest(); }
    read() { return this._result || null; }
  }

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
  // Public-key cryptography, ciphers and KDFs: script_crypto.rs, through
  // `native.crypto(op, json)` (bytes as base64).
  // Node's error codes for script_crypto.rs's messages.
  const CRYPTO_ERRORS = [
    [/^Passphrase required/, "ERR_MISSING_PASSPHRASE", TypeError],
    [/unable to authenticate data/, null, Error],
    [/^Invalid key length/, "ERR_CRYPTO_INVALID_KEYLEN", RangeError],
    [/^Invalid initialization vector/, "ERR_CRYPTO_INVALID_IV", TypeError],
    [/^Supplied key is too (small|large)/, "ERR_CRYPTO_INVALID_KEYLEN", RangeError],
    [/^Unknown DH group/, "ERR_CRYPTO_UNKNOWN_DH_GROUP", Error],
    [/^bad generator/, "ERR_OSSL_DH_BAD_GENERATOR", Error],
    [/^Incompatible key types/, "ERR_CRYPTO_INCOMPATIBLE_KEY", Error],
    [/^Unsupported JWK Key Type/, "ERR_CRYPTO_JWK_UNSUPPORTED_KEY_TYPE", Error],
    [/^operation not supported for this keytype/, "ERR_OSSL_EVP_OPERATION_NOT_SUPPORTED_FOR_THIS_KEYTYPE", Error],
    [/^Unknown cipher/, "ERR_CRYPTO_UNKNOWN_CIPHER", Error],
    [/^bad decrypt|^Bad decrypt/, "ERR_OSSL_BAD_DECRYPT", Error],
  ];
  const cryptoCall = (op, arg) => {
    try {
      return JSON.parse(native.crypto(op, JSON.stringify(arg)));
    } catch (e) {
      const message = String((e && e.message) || e);
      const known = CRYPTO_ERRORS.find(([re]) => re.test(message));
      const err = new (known ? known[2] : Error)(message);
      const code = known ? known[1] : "ERR_OSSL_UNSUPPORTED";
      if (code) err.code = code;
      throw err;
    }
  };
  const b64Of = (data, enc) => b64Encode(toBytes(data, enc), false);
  const fromB64 = (s) => Buffer.from(b64Decode(s || ""));

  class KeyObject {
    // `secret` with its bytes; `private`/`public` with script_crypto.rs's
    // JSON (its PKCS#8 or SPKI DER).
    constructor(type, key) {
      this.type = type;
      if (type === "secret") this._key = key;
      else Object.defineProperty(this, "_json", { value: key });
    }
    static from(cryptoKey) {
      if (!(cryptoKey instanceof CryptoKey)) throw new TypeError("The \"key\" argument must be an instance of CryptoKey");
      return cryptoKey.type === "secret" ? new KeyObject("secret", cryptoKey._key) : new KeyObject(cryptoKey.type, cryptoKey._json);
    }
    get symmetricKeySize() { return this.type === "secret" ? this._key.length : undefined; }
    get asymmetricKeyType() { return this.type === "secret" ? undefined : this._json.type; }
    get asymmetricKeyDetails() {
      if (this.type === "secret") return undefined;
      const d = Object.assign({}, this._json.details);
      if (d.publicExponent !== undefined) d.publicExponent = BigInt(d.publicExponent);
      return d;
    }
    export(options = {}) {
      if (this.type === "secret") {
        const b = Buffer.from(this._key);
        if (options.format === "jwk") return { kty: "oct", k: b.toString("base64url") };
        return b;
      }
      const format = options.format || "pem";
      // Encrypted with the cipher asked: PKCS#8 (PBES2), or PKCS#1 / SEC1
      // in the traditional PEM format.
      const encrypt = options.cipher !== undefined && options.passphrase !== undefined;
      const r = cryptoCall("export", {
        key: this._json, format, type: options.type,
        passphrase: encrypt ? b64Of(options.passphrase) : undefined, cipher: encrypt ? String(options.cipher) : undefined,
      });
      if (format === "jwk") return r.jwk;
      if (format === "der") return fromB64(r.data);
      return r.pem;
    }
    equals(other) {
      if (!(other instanceof KeyObject) || other.type !== this.type) return false;
      return this.type === "secret" ? Buffer.from(this._key).equals(Buffer.from(other._key)) : this._json.der === other._json.der;
    }
    toCryptoKey(algorithm, extractable, usages) { return subtle._fromKeyObject(this, algorithm, extractable, usages); }
    get [Symbol.toStringTag]() { return "KeyObject"; }
  }

  // A key argument as Node takes it (PEM, DER, JWK, KeyObject, CryptoKey,
  // or `{key, format, type, passphrase}`) → script_crypto.rs's JSON.
  function keyJson(input, kind) {
    let options = {};
    let key = input;
    if (input && typeof input === "object" && !ArrayBuffer.isView(input) && !(input instanceof KeyObject) && !(input instanceof CryptoKey) && "key" in input) {
      options = input;
      key = input.key;
    }
    if (key instanceof CryptoKey) key = KeyObject.from(key);
    if (key instanceof KeyObject) {
      if (key.type === "secret") throw new TypeError("Invalid key object type secret, expected " + kind);
      if (kind === "private" && key.type !== "private") throw new TypeError("Invalid key object type public, expected private.");
      if (kind === "public" && key.type === "private") return cryptoCall("import", { kind: "public", format: "der", type: "pkcs8", data: key._json.der });
      return key._json;
    }
    const passphrase = options.passphrase === undefined ? undefined : b64Of(options.passphrase);
    if (options.format === "jwk") return cryptoCall("import", { kind, format: "jwk", jwk: key });
    if (key && typeof key === "object" && !ArrayBuffer.isView(key) && key.kty) return cryptoCall("import", { kind, format: "jwk", jwk: key });
    const text = typeof key === "string" ? key : null;
    if (options.format === "der" || (text === null && !Buffer.from(toBytes(key)).toString("latin1").includes("-----BEGIN"))) {
      const bytes = typeof key === "string" ? Buffer.from(key, options.encoding || "base64") : toBytes(key);
      return cryptoCall("import", { kind, format: "der", type: options.type, data: b64Encode(bytes, false), passphrase });
    }
    const pem = text !== null ? text : Buffer.from(toBytes(key)).toString("utf8");
    return cryptoCall("import", { kind, format: "pem", data: pem, passphrase });
  }
  const createPrivateKey = (key) => new KeyObject("private", keyJson(key, "private"));
  const createPublicKey = (key) => new KeyObject("public", keyJson(key, "public"));
  const createSecretKey = (key, enc) => new KeyObject("secret", Uint8Array.from(toBytes(key, enc)));

  // The options of a key argument (padding, salt length, DSA encoding).
  const keyOptions = (key) => (key && typeof key === "object" && !ArrayBuffer.isView(key) && !(key instanceof KeyObject) && !(key instanceof CryptoKey) && "key" in key ? key : {});
  const PADDING = { 1: "pkcs1", 3: "none", 4: "oaep", 6: "pss" };

  function signBytes(hash, data, key) {
    const o = keyOptions(key);
    const r = cryptoCall("sign", {
      key: keyJson(key, "private"),
      hash: hash || null,
      data: b64Encode(data, false),
      padding: PADDING[o.padding] || "pkcs1",
      saltLength: o.saltLength,
      dsaEncoding: o.dsaEncoding || "der",
      context: o.context ? b64Of(o.context) : null,
    });
    return fromB64(r.data);
  }
  function verifyBytes(hash, data, key, signature) {
    const o = keyOptions(key);
    return cryptoCall("verify", {
      key: keyJson(key, "public"),
      hash: hash || null,
      data: b64Encode(data, false),
      signature: b64Encode(toBytes(signature), false),
      padding: PADDING[o.padding] || "pkcs1",
      saltLength: o.saltLength,
      dsaEncoding: o.dsaEncoding || "der",
      context: o.context ? b64Of(o.context) : null,
    }).ok;
  }

  class Sign extends Writable {
    constructor(alg) { super(); this._alg = alg; this._chunks = []; }
    _write(chunk, enc, cb) { this._chunks.push(toBytes(chunk)); cb(); }
    update(data, enc) { this._chunks.push(toBytes(data, enc)); return this; }
    sign(key, enc) { return output(signBytes(this._alg, concatBytes(this._chunks), key), enc); }
  }
  class Verify extends Writable {
    constructor(alg) { super(); this._alg = alg; this._chunks = []; }
    _write(chunk, enc, cb) { this._chunks.push(toBytes(chunk)); cb(); }
    update(data, enc) { this._chunks.push(toBytes(data, enc)); return this; }
    verify(key, signature, enc) { return verifyBytes(this._alg, concatBytes(this._chunks), key, typeof signature === "string" ? Buffer.from(signature, enc || "utf8") : signature); }
  }
  const later = (cb, fn) => {
    if (typeof cb !== "function") return fn();
    let r;
    try { r = fn(); } catch (e) { queueMicrotask(() => cb(e)); return undefined; }
    queueMicrotask(() => cb(null, r));
    return undefined;
  };

  function rsaCrypt(op, defaultPadding, key, buffer) {
    const o = keyOptions(key);
    const padding = PADDING[o.padding === undefined ? defaultPadding : o.padding] || "oaep";
    const kind = op === "publicEncrypt" || op === "publicDecrypt" ? "public" : "private";
    const r = cryptoCall("rsa", {
      op,
      key: keyJson(key, kind),
      padding,
      oaepHash: o.oaepHash || "sha1",
      oaepLabel: o.oaepLabel ? b64Of(o.oaepLabel) : null,
      data: b64Of(buffer),
    });
    return fromB64(r.data);
  }

  // Key pairs: KeyObjects, or exported as the encodings ask.
  function keyPairSync(type, options = {}) {
    const t = String(type).toLowerCase();
    const r = cryptoCall("generate", {
      type: t, modulusLength: options.modulusLength, publicExponent: options.publicExponent, namedCurve: options.namedCurve,
      divisorLength: options.divisorLength, group: options.group, primeLength: options.primeLength,
      prime: options.prime === undefined ? undefined : b64Of(options.prime),
      generator: options.generator === undefined ? undefined : b64Encode(generatorBytes(options.generator), false),
    });
    const pub = new KeyObject("public", r.public);
    const priv = new KeyObject("private", r.private);
    return {
      publicKey: options.publicKeyEncoding ? pub.export(options.publicKeyEncoding) : pub,
      privateKey: options.privateKeyEncoding ? priv.export(options.privateKeyEncoding) : priv,
    };
  }

  // Ciphers: update gives what can be given (stream ciphers and AEAD all,
  // CBC/ECB whole blocks), final the rest. AES-GCM and ChaCha20-Poly1305
  // encrypt and decrypt in update (the keystream at the offset reached);
  // final computes the tag and, deciphering, checks it. Key wrap works
  // per update, as OpenSSL's.
  const cipherInfo = (name) => {
    const alg = String(name).toLowerCase();
    if (!CIPHERS.includes(alg)) {
      const e = new Error("Unknown cipher");
      e.code = "ERR_CRYPTO_UNKNOWN_CIPHER";
      throw e;
    }
    return {
      alg,
      aead: /gcm|poly1305/.test(alg),
      wrap: /wrap/.test(alg),
      stream: /ctr|^chacha20$/.test(alg),
      block: /^des/.test(alg) ? 8 : 16,
    };
  };
  const tagLengthOk = (alg, n) => (alg === "chacha20-poly1305" ? n >= 1 && n <= 16 : n === 4 || n === 8 || (n >= 12 && n <= 16));
  const invalidTag = (n) => {
    const e = new TypeError("Invalid authentication tag length: " + n);
    e.code = "ERR_CRYPTO_INVALID_AUTH_TAG";
    return e;
  };
  const invalidIv = () => {
    const e = new TypeError("Invalid initialization vector");
    e.code = "ERR_CRYPTO_INVALID_IV";
    return e;
  };
  class Cipheriv extends Transform {
    constructor(alg, key, iv, options, decrypt) {
      super();
      this._info = cipherInfo(alg);
      this._key = b64Of(key instanceof KeyObject ? key._key : key);
      this._iv = iv === null || iv === undefined ? "" : b64Of(iv);
      this._decrypt = decrypt;
      this._chunks = [];
      this._given = 0;
      this._padding = true;
      this._aad = [];
      this._tag = null;
      this._tagLength = options && options.authTagLength !== undefined ? options.authTagLength : null;
      this._done = false;
      const info = this._info;
      if (info.aead) {
        if (this._tagLength !== null && !tagLengthOk(info.alg, this._tagLength)) throw invalidTag(this._tagLength);
        // Checks the key and the IV now, as Node does.
        cryptoCall("aeadXor", { alg: info.alg, key: this._key, iv: this._iv, offset: 0, data: "" });
      } else if (info.wrap) {
        if (fromB64(this._iv).length !== (/pad/.test(info.alg) ? 4 : 8)) throw invalidIv();
      }
    }
    _run(data, padding) {
      return cryptoCall("cipher", {
        alg: this._info.alg, key: this._key, iv: this._iv, decrypt: this._decrypt, padding, data: b64Encode(data, false),
      });
    }
    update(data, inEnc, outEnc) {
      if (this._done) throw new Error("Unsupported state");
      const bytes = toBytes(data, inEnc);
      const info = this._info;
      let out = new Uint8Array(0);
      if (info.aead) {
        out = fromB64(cryptoCall("aeadXor", { alg: info.alg, key: this._key, iv: this._iv, offset: this._given, data: b64Encode(bytes, false) }).data);
        this._given += bytes.length;
        this._chunks.push(this._decrypt ? Uint8Array.from(bytes) : out);
      } else if (info.wrap) {
        out = fromB64(this._run(bytes, false).data);
      } else {
        this._chunks.push(bytes);
        const all = concatBytes(this._chunks);
        let ready = info.stream ? all.length : all.length - (all.length % info.block);
        if (!info.stream && this._decrypt && this._padding && ready === all.length) ready -= info.block;
        if (ready > this._given) {
          const r = fromB64(this._run(all.subarray(0, ready), false).data);
          out = r.subarray(this._given);
          this._given = ready;
        }
      }
      return this._out(out, outEnc, false);
    }
    // Text output goes through a StringDecoder, as Node's: base64 and
    // UTF-8 split across update and final join up.
    _out(bytes, outEnc, last) {
      if (!outEnc || outEnc === "buffer") return Buffer.from(bytes);
      if (!this._decoder) this._decoder = new StringDecoder(outEnc);
      return last ? this._decoder.end(Buffer.from(bytes)) : this._decoder.write(Buffer.from(bytes));
    }
    final(outEnc) {
      if (this._done) throw new Error("Unsupported state");
      this._done = true;
      const info = this._info;
      if (info.wrap) return this._out(new Uint8Array(0), outEnc, true);
      if (info.aead) {
        const tag = fromB64(cryptoCall("aeadTag", {
          alg: info.alg, key: this._key, iv: this._iv, aad: b64Encode(concatBytes(this._aad), false), data: b64Encode(concatBytes(this._chunks), false),
        }).tag);
        if (this._decrypt) {
          const want = this._tag;
          if (!want || !timingSafeEqual(tag.subarray(0, want.length), want)) throw new Error("Unsupported state or unable to authenticate data");
        } else {
          this._authTag = tag.subarray(0, this._tagLength || 16);
        }
        return this._out(new Uint8Array(0), outEnc, true);
      }
      const all = concatBytes(this._chunks);
      const bytes = fromB64(this._run(all, this._padding).data);
      const given = info.stream ? this._given : Math.min(this._given, bytes.length);
      return this._out(bytes.subarray(given), outEnc, true);
    }
    setAutoPadding(on = true) { this._padding = !!on; return this; }
    setAAD(aad) {
      if (this._given > 0 || this._done) throw new Error("Invalid state for operation setAAD");
      this._aad.push(Uint8Array.from(toBytes(aad)));
      return this;
    }
    setAuthTag(tag) {
      const bytes = Uint8Array.from(toBytes(tag));
      if (!this._decrypt || this._done) throw new Error("Invalid state for operation setAuthTag");
      const fixed = this._tagLength !== null ? this._tagLength : this._info.alg === "chacha20-poly1305" ? 16 : null;
      if (!tagLengthOk(this._info.alg, bytes.length) || (fixed !== null && bytes.length !== fixed)) throw invalidTag(bytes.length);
      this._tag = bytes;
      return this;
    }
    getAuthTag() {
      if (!this._authTag) throw new Error("Invalid state for operation getAuthTag");
      return Buffer.from(this._authTag);
    }
    _transform(chunk, enc, cb) { cb(null, this.update(chunk)); }
    _flush(cb) { try { cb(null, this.final()); } catch (e) { cb(e); } }
  }
  const WRAP_CIPHERS = [128, 192, 256].flatMap((b) => ["id-aes" + b + "-wrap", "id-aes" + b + "-wrap-pad", "aes" + b + "-wrap", "aes" + b + "-wrap-pad", "aes-" + b + "-wrap", "aes-" + b + "-wrap-pad"]);
  const CIPHERS = ["aes-128-cbc", "aes-192-cbc", "aes-256-cbc", "aes-128-ctr", "aes-192-ctr", "aes-256-ctr", "aes-128-ecb", "aes-192-ecb", "aes-256-ecb", "aes-128-gcm", "aes-192-gcm", "aes-256-gcm", "chacha20-poly1305", "chacha20", "id-aes128-gcm", "id-aes192-gcm", "id-aes256-gcm", "des-ede3-cbc", "des3", "des-ede3", "des-ede3-ecb"].concat(WRAP_CIPHERS).sort();

  function scryptSync(password, salt, keylen, options = {}) {
    const r = cryptoCall("scrypt", {
      password: b64Of(password), salt: b64Of(salt), length: keylen,
      N: options.N || options.cost || 16384, r: options.r || options.blockSize || 8,
      p: options.p || options.parallelization || 1, maxmem: options.maxmem || 32 << 20,
    });
    return fromB64(r.data);
  }
  function hkdfSync(digest, ikm, salt, info, keylen) {
    const key = ikm instanceof KeyObject ? ikm._key : ikm;
    const r = cryptoCall("hkdf", { hash: digest, ikm: b64Of(key), salt: b64Of(salt), info: b64Of(info), length: keylen });
    return fromB64(r.data).buffer;
  }

  class ECDH {
    constructor(curve) { this._curve = curve; this._keys = null; }
    static convertKey(key, curve, inEnc, outEnc, format) {
      const r = cryptoCall("ecPoint", { curve, point: b64Of(key, inEnc), compressed: format === "compressed" });
      return output(fromB64(r.data), outEnc);
    }
    generateKeys(enc, format) { this._keys = cryptoCall("ecdhRaw", { curve: this._curve }); return this.getPublicKey(enc, format); }
    setPrivateKey(key, enc) { this._keys = cryptoCall("ecdhRaw", { curve: this._curve, private: b64Of(key, enc) }); return this; }
    getPrivateKey(enc) { return output(fromB64(this._keys.private), enc); }
    getPublicKey(enc, format) { return output(fromB64(format === "compressed" ? this._keys.compressed : this._keys.public), enc); }
    computeSecret(other, inEnc, outEnc) {
      if (!this._keys) throw new Error("Invalid key pair");
      const r = cryptoCall("ecdhRaw", { curve: this._curve, private: this._keys.private, other: b64Of(other, inEnc) });
      return output(fromB64(r.secret), outEnc);
    }
  }

  // Finite-field Diffie-Hellman (script_crypto/ff.rs): the keys as bytes.
  const generatorBytes = (g, enc) => {
    if (typeof g === "number") {
      const out = [];
      for (let v = g; v > 0; v = Math.floor(v / 256)) out.unshift(v % 256);
      return Uint8Array.from(out.length ? out : [0]);
    }
    return toBytes(g, enc);
  };
  class DiffieHellmanGroup {
    constructor(prime, generator) {
      Object.defineProperty(this, "_p", { value: prime });
      Object.defineProperty(this, "_g", { value: generator });
      Object.defineProperty(this, "_keys", { value: { private: null, public: null }, writable: true });
      this.verifyError = 0;
    }
    generateKeys(enc) {
      if (!this._keys.private || !this._keys.public) {
        this._keys = cryptoCall("dhKeys", { prime: this._p, generator: this._g, private: this._keys.private });
      }
      return this.getPublicKey(enc);
    }
    computeSecret(other, inEnc, outEnc) {
      const r = cryptoCall("dhSecret", { prime: this._p, private: this._keys.private || "AA==", other: b64Of(other, inEnc) });
      if (!this._keys.private) throw new Error("Invalid key pair");
      return output(fromB64(r.secret), outEnc);
    }
    getPrime(enc) { return output(fromB64(this._p), enc); }
    getGenerator(enc) { return output(fromB64(this._g), enc); }
    getPublicKey(enc) {
      if (!this._keys.public) throw new Error("No public key - did you forget to generate one?");
      return output(fromB64(this._keys.public), enc);
    }
    getPrivateKey(enc) {
      if (!this._keys.private) throw new Error("No private key - did you forget to generate one?");
      return output(fromB64(this._keys.private), enc);
    }
  }
  class DiffieHellman extends DiffieHellmanGroup {
    constructor(prime, generator) {
      super(prime, generator);
      this.verifyError = cryptoCall("dhCheck", { prime, generator }).verifyError;
    }
    setPublicKey(key, enc) { this._keys = { private: this._keys.private, public: b64Of(key, enc) }; return this; }
    setPrivateKey(key, enc) { this._keys = { private: b64Of(key, enc), public: null }; return this; }
  }
  function createDiffieHellman(prime, primeEncoding, generator, generatorEncoding) {
    if (typeof prime === "number") {
      const g = primeEncoding === undefined ? 2 : primeEncoding;
      const r = cryptoCall("dhGenerate", { bits: prime, generator: b64Encode(generatorBytes(g, generator), false) });
      return new DiffieHellman(r.prime, r.generator);
    }
    if (typeof primeEncoding !== "string") {
      generatorEncoding = generator;
      generator = primeEncoding;
      primeEncoding = undefined;
    }
    const g = generator === undefined ? 2 : generator;
    return new DiffieHellman(b64Of(prime, primeEncoding), b64Encode(generatorBytes(g, generatorEncoding), false));
  }
  function getDiffieHellman(name) {
    const r = cryptoCall("dhGroup", { group: String(name) });
    return new DiffieHellmanGroup(r.prime, r.generator);
  }

  // Node's constructors (`new crypto.Hmac(...)`, `instanceof Decipheriv`).
  class Hmac extends Hash {
    constructor(alg, key, options) { super(alg, Uint8Array.from(toBytes(key instanceof KeyObject ? key._key : key)), options); }
  }
  class Decipheriv extends Cipheriv {
    constructor(alg, key, iv, options) { super(alg, key, iv, options, true); }
  }

  // getCipherInfo: OpenSSL's names, NIDs and sizes (as Node 26 reports them).
  const CIPHER_INFO = {
    "aes-128-cbc": ["aes-128-cbc", 419, "cbc", 16, 16, 16], "aes-192-cbc": ["aes-192-cbc", 423, "cbc", 24, 16, 16], "aes-256-cbc": ["aes-256-cbc", 427, "cbc", 32, 16, 16],
    "aes-128-ctr": ["aes-128-ctr", 904, "ctr", 16, 16, 1], "aes-192-ctr": ["aes-192-ctr", 905, "ctr", 24, 16, 1], "aes-256-ctr": ["aes-256-ctr", 906, "ctr", 32, 16, 1],
    "aes-128-ecb": ["aes-128-ecb", 418, "ecb", 16, 0, 16], "aes-192-ecb": ["aes-192-ecb", 422, "ecb", 24, 0, 16], "aes-256-ecb": ["aes-256-ecb", 426, "ecb", 32, 0, 16],
    "id-aes128-gcm": ["id-aes128-gcm", 895, "gcm", 16, 12, 1], "id-aes192-gcm": ["id-aes192-gcm", 898, "gcm", 24, 12, 1], "id-aes256-gcm": ["id-aes256-gcm", 901, "gcm", 32, 12, 1],
    "chacha20-poly1305": ["chacha20-poly1305", 1018, "stream", 32, 12, 0], chacha20: ["chacha20", 1019, "stream", 32, 16, 0],
    "des-ede3-cbc": ["des-ede3-cbc", 44, "cbc", 24, 8, 8], "des-ede3": ["des-ede3", 33, "ecb", 24, 0, 8],
    "id-aes128-wrap": ["id-aes128-wrap", 788, "wrap", 16, 8, 8], "id-aes192-wrap": ["id-aes192-wrap", 789, "wrap", 24, 8, 8], "id-aes256-wrap": ["id-aes256-wrap", 790, "wrap", 32, 8, 8],
    "id-aes128-wrap-pad": ["id-aes128-wrap-pad", 897, "wrap", 16, 4, 8], "id-aes192-wrap-pad": ["id-aes192-wrap-pad", 900, "wrap", 24, 4, 8], "id-aes256-wrap-pad": ["id-aes256-wrap-pad", 903, "wrap", 32, 4, 8],
  };
  const cipherInfoName = (name) => {
    const n = String(name).toLowerCase();
    if (CIPHER_INFO[n]) return n;
    if (n === "des3" || n === "des-ede3-ecb") return n === "des3" ? "des-ede3-cbc" : "des-ede3";
    const m = /^(?:id-)?aes-?(128|192|256)-(gcm|wrap|wrap-pad)$/.exec(n);
    return m ? "id-aes" + m[1] + "-" + m[2] : null;
  };
  function getCipherInfo(nameOrNid, options = {}) {
    const key = typeof nameOrNid === "number" ? Object.keys(CIPHER_INFO).find((k) => CIPHER_INFO[k][1] === nameOrNid) : cipherInfoName(nameOrNid);
    const row = key && CIPHER_INFO[key];
    if (!row) return undefined;
    const [name, nid, mode, keyLength, ivLength, blockSize] = row;
    if (options.keyLength !== undefined && options.keyLength !== keyLength) return undefined;
    if (options.ivLength !== undefined && options.ivLength !== ivLength && !(mode === "gcm" && options.ivLength > 0)) return undefined;
    const info = { mode, name, nid, keyLength };
    if (blockSize) info.blockSize = blockSize;
    if (ivLength) info.ivLength = mode === "gcm" && options.ivLength ? options.ivLength : ivLength;
    return info;
  }

  // Primes (script_crypto/ff.rs).
  const bigintBytes = (n) => {
    let hex = BigInt(n).toString(16);
    if (hex.length % 2) hex = "0" + hex;
    return Buffer.from(hex, "hex");
  };
  const primeError = (message, code) => {
    const e = new (code === "ERR_OUT_OF_RANGE" ? RangeError : Error)(message);
    e.code = code;
    return e;
  };
  function checkPrimeSync(candidate) {
    const bytes = typeof candidate === "bigint" ? bigintBytes(candidate) : toBytes(candidate);
    return cryptoCall("checkPrime", { candidate: b64Encode(bytes, false) }).prime;
  }
  function generatePrimeSync(size, options = {}) {
    let r;
    try {
      r = cryptoCall("generatePrime", {
        bits: size, safe: !!options.safe,
        add: options.add === undefined ? null : b64Encode(typeof options.add === "bigint" ? bigintBytes(options.add) : toBytes(options.add), false),
        rem: options.rem === undefined ? null : b64Encode(typeof options.rem === "bigint" ? bigintBytes(options.rem) : toBytes(options.rem), false),
      });
    } catch (e) {
      if (/bits too small/.test(e.message)) throw primeError("error:01800076:bignum routines::bits too small", "ERR_OSSL_BN_BITS_TOO_SMALL");
      if (/options\.add/.test(e.message)) throw primeError("invalid options.add", "ERR_OUT_OF_RANGE");
      throw e;
    }
    const bytes = fromB64(r.prime);
    return options.bigint ? BigInt("0x" + bytes.toString("hex")) : arrayBuffer(bytes);
  }

  // UUID v7: a millisecond timestamp, then random bits (RFC 9562).
  function randomUUIDv7() {
    const b = native.random(16);
    let ms = Date.now();
    for (let i = 5; i >= 0; i--) { b[i] = ms % 256; ms = Math.floor(ms / 256); }
    b[6] = (b[6] & 0x0f) | 0x70;
    b[8] = (b[8] & 0x3f) | 0x80;
    const h = Buffer.from(b).toString("hex");
    return h.slice(0, 8) + "-" + h.slice(8, 12) + "-" + h.slice(12, 16) + "-" + h.slice(16, 20) + "-" + h.slice(20);
  }

  // Netscape SPKAC (`crypto.Certificate`).
  const spkacOf = (spkac, enc) => cryptoCall("spkac", { data: b64Encode(toBytes(spkac, enc), false) });
  class Certificate {
    static verifySpkac(spkac, enc) { try { return spkacOf(spkac, enc).valid; } catch (e) { return false; } }
    static exportPublicKey(spkac, enc) { try { return Buffer.from(spkacOf(spkac, enc).publicKey); } catch (e) { return Buffer.alloc(0); } }
    static exportChallenge(spkac, enc) { try { return fromB64(spkacOf(spkac, enc).challenge); } catch (e) { return Buffer.alloc(0); } }
    verifySpkac(spkac, enc) { return Certificate.verifySpkac(spkac, enc); }
    exportPublicKey(spkac, enc) { return Certificate.exportPublicKey(spkac, enc); }
    exportChallenge(spkac, enc) { return Certificate.exportChallenge(spkac, enc); }
  }

  // X.509 certificates (script_crypto/x509.rs reads them; the checks are
  // OpenSSL's X509_check_host / _email / _ip rules).
  const hostLabelOk = (c, multi) => /[0-9A-Za-z-]/.test(c) || (multi && c === ".");
  function hostMatch(pattern, host, o) {
    const p = pattern.toLowerCase();
    const h = host.toLowerCase();
    const star = p.indexOf("*");
    if (star < 0 || !o.wildcards) return p === h;
    // One star, in the first label, with two dots after it.
    const firstDot = p.indexOf(".");
    if (p.indexOf("*", star + 1) >= 0 || (firstDot >= 0 && star > firstDot) || p.slice(star).split(".").length < 3) return p === h;
    const prefix = p.slice(0, star);
    const suffix = p.slice(star + 1);
    const label = p.slice(0, firstDot);
    if (label !== "*" && (!o.partial || label.startsWith("xn--"))) return p === h;
    if (h.length < prefix.length + suffix.length || !h.startsWith(prefix) || !h.endsWith(suffix)) return false;
    const middle = h.slice(prefix.length, h.length - suffix.length);
    const whole = prefix === "" && suffix.startsWith(".");
    if (whole && middle === "") return false;
    if (!whole && h.startsWith("xn--")) return false;
    if (middle === "*") return true;
    return [...middle].every((c) => hostLabelOk(c, whole && o.multi));
  }
  function ipBytes(ip) {
    const v4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(ip);
    if (v4) {
      const b = v4.slice(1).map(Number);
      return b.every((x) => x <= 255) ? b : null;
    }
    if (!/^[0-9a-fA-F:.]+$/.test(ip) || ip.split("::").length > 2) return null;
    const [head, tail] = ip.includes("::") ? ip.split("::") : [ip, null];
    const groups = (part) => {
      if (!part) return [];
      const out = [];
      for (const g of part.split(":")) {
        if (g.includes(".")) {
          const b = ipBytes(g);
          if (!b || b.length !== 4) return null;
          out.push((b[0] << 8) | b[1], (b[2] << 8) | b[3]);
        } else if (/^[0-9a-fA-F]{1,4}$/.test(g)) out.push(parseInt(g, 16));
        else return null;
      }
      return out;
    };
    const a = groups(head);
    const b = tail === null ? [] : groups(tail);
    if (!a || !b) return null;
    const fill = 8 - a.length - b.length;
    if ((tail === null && fill !== 0) || (tail !== null && fill < 1)) return null;
    return a.concat(new Array(tail === null ? 0 : fill).fill(0), b).flatMap((g) => [g >> 8, g & 255]);
  }
  const sameEmail = (a, b) => {
    if (a.length !== b.length) return false;
    const at = Math.max(a.lastIndexOf("@"), b.lastIndexOf("@"));
    if (at < 0) return a === b;
    return a.slice(0, at) === b.slice(0, at) && a.slice(at).toLowerCase() === b.slice(at).toLowerCase();
  };
  class X509Certificate {
    constructor(buffer) {
      const bytes = typeof buffer === "string" ? utf8Encode(buffer) : toBytes(buffer);
      const text = Buffer.from(bytes).toString("latin1");
      const info = text.includes("-----BEGIN") ? cryptoCall("x509", { pem: text }) : cryptoCall("x509", { data: b64Encode(bytes, false) });
      Object.defineProperty(this, "_info", { value: info });
    }
    get subject() { return this._info.subject; }
    get issuer() { return this._info.issuer; }
    get subjectAltName() { return this._info.subjectAltName === null ? undefined : this._info.subjectAltName; }
    get infoAccess() { return this._info.infoAccess === null ? undefined : this._info.infoAccess; }
    get validFrom() { return this._info.validFrom; }
    get validTo() { return this._info.validTo; }
    get validFromDate() { return new Date(this._info.validFromDate); }
    get validToDate() { return new Date(this._info.validToDate); }
    get fingerprint() { return this._info.fingerprint; }
    get fingerprint256() { return this._info.fingerprint256; }
    get fingerprint512() { return this._info.fingerprint512; }
    get serialNumber() { return this._info.serialNumber; }
    get ca() { return this._info.ca; }
    get keyUsage() { return this._info.keyUsage === null ? undefined : this._info.keyUsage.slice(); }
    get signatureAlgorithm() { return this._info.signatureAlgorithm === null ? undefined : this._info.signatureAlgorithm; }
    get signatureAlgorithmOid() { return this._info.signatureAlgorithmOid; }
    get issuerCertificate() { return undefined; }
    get raw() { return fromB64(this._info.raw); }
    get publicKey() {
      if (!this._info.publicKey) throw new Error("Unsupported certificate public key");
      return new KeyObject("public", this._info.publicKey);
    }
    checkHost(name, options = {}) {
      const o = { wildcards: options.wildcards !== false, partial: options.partialWildcards !== false, multi: !!options.multiLabelWildcards, subject: options.subject || "default" };
      const info = this._info;
      const patterns = info.dns.slice();
      if (o.subject === "always" || (o.subject === "default" && info.dns.length === 0)) patterns.push(...info.subjectCN);
      return patterns.find((p) => hostMatch(p, String(name), o));
    }
    checkEmail(email, options = {}) {
      const info = this._info;
      const subject = options.subject || "default";
      const candidates = info.emails.slice();
      if (subject === "always" || (subject === "default" && info.emails.length === 0)) candidates.push(...info.subjectEmail);
      return candidates.some((c) => sameEmail(c, String(email))) ? email : undefined;
    }
    checkIP(ip) {
      const want = ipBytes(String(ip));
      if (!want) {
        const e = new TypeError("The argument 'ip' is invalid. Received '" + ip + "'");
        e.code = "ERR_INVALID_ARG_VALUE";
        throw e;
      }
      return this._info.ips.some((b) => {
        const have = fromB64(b);
        return have.length === want.length && want.every((x, i) => have[i] === x);
      }) ? ip : undefined;
    }
    checkIssued(other) {
      if (!(other instanceof X509Certificate)) throw new TypeError("The \"otherCert\" argument must be an instance of X509Certificate");
      return this._info.issuerDer === other._info.subjectDer;
    }
    checkPrivateKey(privateKey) {
      if (!(privateKey instanceof KeyObject) || privateKey.type !== "private") throw new TypeError("The \"privateKey\" argument must be a private KeyObject");
      if (!this._info.publicKey) return false;
      return keyJson(privateKey, "public").der === this._info.publicKey.der;
    }
    verify(publicKey) {
      if (!(publicKey instanceof KeyObject) || publicKey.type !== "public") throw new TypeError("The \"publicKey\" argument must be a public KeyObject");
      const v = this._info.verify;
      try {
        return cryptoCall("verify", {
          key: publicKey._json, hash: v.hash, data: this._info.tbs, signature: this._info.signature,
          padding: v.padding, saltLength: v.saltLength === null ? undefined : v.saltLength, dsaEncoding: "der",
        }).ok;
      } catch (e) {
        return false;
      }
    }
    toString() { return this._info.pem; }
    toJSON() { return this._info.pem; }
    toLegacyObject() {
      const info = this._info;
      const k = info.legacyKey || {};
      const out = {
        subject: Object.assign({}, info.subjectObject),
        issuer: Object.assign({}, info.issuerObject),
        subjectaltname: this.subjectAltName,
        infoAccess: info.infoAccessObject || undefined,
        ca: info.ca,
        modulus: k.modulus,
        exponent: k.exponent,
        pubkey: k.pubkey ? fromB64(k.pubkey) : undefined,
        bits: k.bits,
        valid_from: info.validFrom,
        valid_to: info.validTo,
        fingerprint: info.fingerprint,
        fingerprint256: info.fingerprint256,
        fingerprint512: info.fingerprint512,
        ext_key_usage: this.keyUsage,
        serialNumber: info.serialNumber,
        raw: this.raw,
      };
      if (k.asn1Curve) {
        out.asn1Curve = k.asn1Curve;
        out.nistCurve = k.nistCurve;
      }
      return out;
    }
    get [Symbol.toStringTag]() { return "X509Certificate"; }
  }

  // WebCrypto: the algorithms above as CryptoKeys.
  class CryptoKey {
    constructor(type, algorithm, extractable, usages, key) {
      this.type = type;
      this.algorithm = algorithm;
      this.extractable = extractable;
      this.usages = usages;
      if (type === "secret") Object.defineProperty(this, "_key", { value: key });
      else Object.defineProperty(this, "_json", { value: key });
    }
    get [Symbol.toStringTag]() { return "CryptoKey"; }
  }
  const SUBTLE_HASHES = { "SHA-1": "sha1", "SHA-256": "sha256", "SHA-384": "sha384", "SHA-512": "sha512" };
  const subtleHash = (h) => {
    const name = String((h && h.name) || h || "").toUpperCase();
    if (!SUBTLE_HASHES[name]) throw notSupported("Unrecognized hash " + name);
    return { name, alg: SUBTLE_HASHES[name] };
  };
  const ALGORITHMS = ["HMAC", "PBKDF2", "HKDF", "RSASSA-PKCS1-V1_5", "RSA-PSS", "RSA-OAEP", "ECDSA", "ECDH", "ED25519", "ED448", "X25519", "X448", "AES-GCM", "AES-CBC", "AES-CTR", "AES-KW"];
  const CANONICAL = { "RSASSA-PKCS1-V1_5": "RSASSA-PKCS1-v1_5", ED25519: "Ed25519", ED448: "Ed448" };
  // The RFC 8032 / RFC 7748 algorithms: one key type each.
  const OKP = ["ED25519", "ED448", "X25519", "X448"];
  const algName = (a) => {
    const n = String((a && a.name) || a || "").toUpperCase();
    if (!ALGORITHMS.includes(n)) throw notSupported("Unrecognized algorithm name " + ((a && a.name) || a));
    return n;
  };
  function notSupported(message) {
    const e = new Error(message);
    e.name = "NotSupportedError";
    return e;
  }
  function invalidAccess(message) {
    const e = new Error(message);
    e.name = "InvalidAccessError";
    return e;
  }
  const arrayBuffer = (u8) => Uint8Array.from(u8).buffer;
  const curveBits = { "P-256": 256, "P-384": 384, "P-521": 528 };
  const nodeCurve = (c) => ({ prime256v1: "P-256", secp384r1: "P-384", secp521r1: "P-521" })[c];

  // The algorithm of an asymmetric CryptoKey, from the key and the asked one.
  function asymmetricAlgorithm(name, json, algorithm) {
    const canonical = CANONICAL[name] || name;
    if (OKP.includes(name)) {
      if (json.type !== name.toLowerCase()) throw invalidAccess("The key is not an " + canonical + " key");
      return { name: canonical };
    }
    if (name === "ECDSA" || name === "ECDH") {
      const curve = nodeCurve(json.details.namedCurve);
      if (json.type !== "ec" || (algorithm.namedCurve && algorithm.namedCurve !== curve)) throw invalidAccess("The key is not an EC key on " + algorithm.namedCurve);
      return { name: canonical, namedCurve: curve };
    }
    if (json.type !== "rsa" && json.type !== "rsa-pss") throw invalidAccess("The key is not an RSA key");
    const e = json.details.publicExponent;
    const exp = [];
    for (let v = e; v > 0; v = Math.floor(v / 256)) exp.unshift(v % 256);
    return { name: canonical, modulusLength: json.details.modulusLength, publicExponent: Uint8Array.from(exp), hash: { name: subtleHash(algorithm.hash).name } };
  }
  const secretKey = (name, algorithm, bytes, extractable, usages) => {
    if (name === "HMAC") return new CryptoKey("secret", { name, hash: { name: subtleHash(algorithm.hash).name }, length: bytes.length * 8 }, !!extractable, usages || [], bytes);
    if (name.startsWith("AES-")) {
      if (![16, 24, 32].includes(bytes.length)) throw new Error("Invalid key length");
      return new CryptoKey("secret", { name, length: bytes.length * 8 }, !!extractable, usages || [], bytes);
    }
    return new CryptoKey("secret", { name }, false, usages || [], bytes);
  };
  const aesAlg = (name, bits) => "aes-" + bits + "-" + name.slice(4).toLowerCase();
  // The key must be for the algorithm used.
  const forAlgorithm = (name, key) => {
    if (!(key instanceof CryptoKey) || String(key.algorithm.name).toUpperCase() !== name) {
      throw invalidAccess("The requested operation is not valid for the provided key");
    }
  };

  // AES-KW (RFC 3394) with the default IV.
  function keyWrap(key, bytes, unwrap) {
    forAlgorithm("AES-KW", key);
    try {
      return arrayBuffer(fromB64(cryptoCall("cipher", {
        alg: "id-aes" + key.algorithm.length + "-wrap", key: b64Encode(key._key, false), iv: "", decrypt: unwrap, data: b64Encode(bytes, false),
      }).data));
    } catch (e) {
      const err = new Error("The operation failed for an operation-specific reason");
      err.name = "OperationError";
      throw err;
    }
  }
  const subtle = {
    async digest(algorithm, data) {
      return arrayBuffer(native.hash(subtleHash(algorithm).alg, toBinary(toBytes(data))));
    },
    async importKey(format, keyData, algorithm, extractable, usages) {
      const name = algName(algorithm);
      if (["HMAC", "PBKDF2", "HKDF"].includes(name) || name.startsWith("AES-")) {
        let raw;
        if (format === "raw") raw = Uint8Array.from(toBytes(keyData));
        else if (format === "jwk" && keyData && keyData.kty === "oct") raw = b64Decode(keyData.k || "");
        else throw notSupported("Unsupported key format " + format + " for " + name);
        return secretKey(name, algorithm, raw, extractable, usages);
      }
      let json;
      let kind;
      if (format === "jwk") {
        kind = keyData.d !== undefined ? "private" : "public";
        json = cryptoCall("import", { kind, format: "jwk", jwk: keyData });
      } else if (format === "spki" || format === "pkcs8") {
        kind = format === "spki" ? "public" : "private";
        json = cryptoCall("import", { kind, format: "der", type: format, data: b64Of(keyData) });
      } else if (format === "raw" && (OKP.includes(name) || name === "ECDSA" || name === "ECDH")) {
        kind = "public";
        const raw = toBytes(keyData);
        const jwk = OKP.includes(name)
          ? { kty: "OKP", crv: CANONICAL[name] || name, x: b64Encode(raw, true) }
          : (() => {
              const n = (raw.length - 1) / 2;
              return { kty: "EC", crv: algorithm.namedCurve, x: b64Encode(raw.subarray(1, 1 + n), true), y: b64Encode(raw.subarray(1 + n), true) };
            })();
        json = cryptoCall("import", { kind, format: "jwk", jwk });
      } else {
        throw notSupported("Unsupported key format " + format + " for " + name);
      }
      return new CryptoKey(kind, asymmetricAlgorithm(name, json, algorithm), !!extractable, usages || [], json);
    },
    _fromKeyObject(keyObject, algorithm, extractable, usages) {
      const name = algName(algorithm);
      if (keyObject.type === "secret") return secretKey(name, algorithm, keyObject._key, extractable, usages);
      return new CryptoKey(keyObject.type, asymmetricAlgorithm(name, keyObject._json, algorithm), !!extractable, usages || [], keyObject._json);
    },
    async exportKey(format, key) {
      if (!key.extractable) throw invalidAccess("key is not extractable");
      if (key.type === "secret") {
        if (format === "raw") return arrayBuffer(key._key);
        if (format === "jwk") {
          const jwk = { kty: "oct", k: b64Encode(key._key, true), ext: true, key_ops: key.usages };
          if (key.algorithm.name === "HMAC") jwk.alg = "HS" + subtleHash(key.algorithm.hash).name.slice(4);
          else if (key.algorithm.name.startsWith("AES-")) jwk.alg = "A" + key.algorithm.length + key.algorithm.name.slice(4);
          return jwk;
        }
        throw notSupported("Unsupported key format " + format);
      }
      if (format === "jwk") {
        const jwk = Object.assign(cryptoCall("export", { key: key._json, format: "jwk" }).jwk, { ext: true, key_ops: key.usages });
        const a = key.algorithm;
        const bits = a.hash ? a.hash.name.slice(4) : "";
        if (a.name === "RSASSA-PKCS1-v1_5") jwk.alg = "RS" + bits;
        else if (a.name === "RSA-PSS") jwk.alg = "PS" + bits;
        else if (a.name === "RSA-OAEP") jwk.alg = bits === "1" ? "RSA-OAEP" : "RSA-OAEP-" + bits;
        else if (a.name === "Ed25519" || a.name === "Ed448") jwk.alg = a.name;
        return jwk;
      }
      if (format === "raw") {
        if (key.type !== "public") throw invalidAccess("Only public keys export as raw");
        return arrayBuffer(fromB64(cryptoCall("export", { key: key._json, format: "raw" }).data));
      }
      const want = format === "spki" ? "public" : format === "pkcs8" ? "private" : null;
      if (!want || key.type !== want) throw invalidAccess("Unsupported key format " + format + " for a " + key.type + " key");
      return arrayBuffer(fromB64(cryptoCall("export", { key: key._json, format: "der", type: format }).data));
    },
    async generateKey(algorithm, extractable, usages) {
      const name = algName(algorithm);
      if (name === "HMAC") {
        const hash = subtleHash(algorithm.hash);
        const bytes = native.random(algorithm.length ? algorithm.length / 8 : hash.alg === "sha384" || hash.alg === "sha512" ? 128 : 64);
        return secretKey(name, algorithm, bytes, extractable, usages);
      }
      if (name.startsWith("AES-")) return secretKey(name, algorithm, native.random(algorithm.length / 8), extractable, usages);
      let spec;
      if (OKP.includes(name)) spec = { type: name.toLowerCase() };
      else if (name === "ECDSA" || name === "ECDH") spec = { type: "ec", namedCurve: algorithm.namedCurve };
      else if (name === "RSASSA-PKCS1-V1_5" || name === "RSA-PSS" || name === "RSA-OAEP") {
        const e = Array.from(toBytes(algorithm.publicExponent || Uint8Array.of(1, 0, 1))).reduce((n, b) => n * 256 + b, 0);
        spec = { type: "rsa", modulusLength: algorithm.modulusLength, publicExponent: e };
      } else throw notSupported("Unsupported algorithm " + name + " for generateKey");
      const r = cryptoCall("generate", spec);
      const use = (k) => (usages || []).filter((u) => (k === "public" ? ["verify", "encrypt", "wrapKey"] : ["sign", "decrypt", "unwrapKey", "deriveKey", "deriveBits"]).includes(u));
      const alg = asymmetricAlgorithm(name, r.public, algorithm);
      return {
        publicKey: new CryptoKey("public", alg, true, name === "ECDH" || name === "X25519" || name === "X448" ? [] : use("public"), r.public),
        privateKey: new CryptoKey("private", alg, !!extractable, use("private"), r.private),
      };
    },
    async sign(algorithm, key, data) {
      const name = algName(algorithm);
      const bytes = toBytes(data);
      if (name === "HMAC") return arrayBuffer(native.hmac(subtleHash(key.algorithm.hash).alg, toBinary(key._key), toBinary(bytes)));
      if (key.type !== "private") throw invalidAccess("Signing needs a private key");
      const hash = OKP.includes(name) ? null : subtleHash(name === "ECDSA" ? algorithm.hash : key.algorithm.hash).alg;
      const r = cryptoCall("sign", {
        key: key._json, hash, data: b64Encode(bytes, false),
        padding: name === "RSA-PSS" ? "pss" : "pkcs1", saltLength: algorithm.saltLength, dsaEncoding: "ieee-p1363",
        context: algorithm.context ? b64Of(algorithm.context) : null,
      });
      return arrayBuffer(fromB64(r.data));
    },
    async verify(algorithm, key, signature, data) {
      const name = algName(algorithm);
      if (name === "HMAC") {
        const mac = new Uint8Array(await subtle.sign(algorithm, key, data));
        const sig = toBytes(signature);
        return mac.length === sig.length && timingSafeEqual(mac, sig);
      }
      const hash = OKP.includes(name) ? null : subtleHash(name === "ECDSA" ? algorithm.hash : key.algorithm.hash).alg;
      return cryptoCall("verify", {
        key: key._json, hash, data: b64Of(data), signature: b64Of(signature),
        padding: name === "RSA-PSS" ? "pss" : "pkcs1", saltLength: algorithm.saltLength === undefined ? undefined : algorithm.saltLength, dsaEncoding: "ieee-p1363",
        context: algorithm.context ? b64Of(algorithm.context) : null,
      }).ok;
    },
    async encrypt(algorithm, key, data) {
      const name = algName(algorithm);
      // As Node: the algorithm is checked for the operation, then the key.
      if (name === "AES-KW") throw notSupported("Unrecognized algorithm name");
      forAlgorithm(name, key);
      if (name === "RSA-OAEP") {
        return arrayBuffer(fromB64(cryptoCall("rsa", { op: "publicEncrypt", key: key._json, padding: "oaep", oaepHash: subtleHash(key.algorithm.hash).alg, oaepLabel: algorithm.label ? b64Of(algorithm.label) : null, data: b64Of(data) }).data));
      }
      const r = cryptoCall("cipher", {
        alg: aesAlg(name, key.algorithm.length), key: b64Encode(key._key, false), iv: b64Of(algorithm.iv || algorithm.counter),
        data: b64Of(data), aad: algorithm.additionalData ? b64Of(algorithm.additionalData) : null, padding: true,
      });
      const out = fromB64(r.data);
      return arrayBuffer(r.tag ? concatBytes([out, fromB64(r.tag).subarray(0, (algorithm.tagLength || 128) / 8)]) : out);
    },
    async decrypt(algorithm, key, data) {
      const name = algName(algorithm);
      // As Node: the algorithm is checked for the operation, then the key.
      if (name === "AES-KW") throw notSupported("Unrecognized algorithm name");
      forAlgorithm(name, key);
      const bytes = toBytes(data);
      if (name === "RSA-OAEP") {
        return arrayBuffer(fromB64(cryptoCall("rsa", { op: "privateDecrypt", key: key._json, padding: "oaep", oaepHash: subtleHash(key.algorithm.hash).alg, oaepLabel: algorithm.label ? b64Of(algorithm.label) : null, data: b64Encode(bytes, false) }).data));
      }
      const tagLength = name === "AES-GCM" ? (algorithm.tagLength || 128) / 8 : 0;
      let r;
      try {
        r = cryptoCall("cipher", {
          alg: aesAlg(name, key.algorithm.length), key: b64Encode(key._key, false), iv: b64Of(algorithm.iv || algorithm.counter), decrypt: true,
          data: b64Encode(bytes.subarray(0, bytes.length - tagLength), false), tag: tagLength ? b64Encode(bytes.subarray(bytes.length - tagLength), false) : null,
          aad: algorithm.additionalData ? b64Of(algorithm.additionalData) : null, padding: true,
        });
      } catch (e) {
        const err = new Error("The operation failed for an operation-specific reason");
        err.name = "OperationError";
        throw err;
      }
      return arrayBuffer(fromB64(r.data));
    },
    async deriveBits(algorithm, key, length) {
      const name = algName(algorithm);
      let bytes;
      if (name === "PBKDF2") bytes = native.pbkdf2(subtleHash(algorithm.hash).alg, toBinary(key._key), toBinary(toBytes(algorithm.salt)), algorithm.iterations >>> 0, length / 8);
      else if (name === "HKDF") bytes = fromB64(cryptoCall("hkdf", { hash: subtleHash(algorithm.hash).alg, ikm: b64Encode(key._key, false), salt: b64Of(algorithm.salt), info: b64Of(algorithm.info), length: length / 8 }).data);
      else if (name === "ECDH" || name === "X25519" || name === "X448") {
        forAlgorithm(name, algorithm.public);
        bytes = fromB64(cryptoCall("ecdh", { private: key._json, public: algorithm.public._json }).data);
        if (length !== null && length !== undefined) bytes = bytes.subarray(0, Math.ceil(length / 8));
      } else throw notSupported("Unsupported algorithm " + name + " for deriveBits");
      return arrayBuffer(bytes);
    },
    async deriveKey(algorithm, key, derivedAlgorithm, extractable, usages) {
      const dname = algName(derivedAlgorithm);
      const length = derivedAlgorithm.length || (dname === "HMAC" ? ({ sha1: 512, sha256: 512, sha384: 1024, sha512: 1024 })[subtleHash(derivedAlgorithm.hash).alg] : 256);
      const bits = await subtle.deriveBits(algorithm, key, length);
      return subtle.importKey("raw", bits, derivedAlgorithm, extractable, usages);
    },
    async wrapKey(format, key, wrappingKey, algorithm) {
      const exported = await subtle.exportKey(format, key);
      const bytes = format === "jwk" ? utf8Encode(JSON.stringify(exported)) : new Uint8Array(exported);
      if (algName(algorithm) === "AES-KW") return keyWrap(wrappingKey, bytes, false);
      return subtle.encrypt(algorithm, wrappingKey, bytes);
    },
    async unwrapKey(format, wrapped, unwrappingKey, unwrapAlgorithm, keyAlgorithm, extractable, usages) {
      const bytes = algName(unwrapAlgorithm) === "AES-KW"
        ? new Uint8Array(keyWrap(unwrappingKey, toBytes(wrapped), true))
        : new Uint8Array(await subtle.decrypt(unwrapAlgorithm, unwrappingKey, wrapped));
      const data = format === "jwk" ? JSON.parse(utf8Decode(bytes)) : bytes;
      return subtle.importKey(format, data, keyAlgorithm, extractable, usages);
    },
  };
  const webcrypto = { getRandomValues, randomUUID, subtle, CryptoKey };
  if (typeof G.CryptoKey === "undefined") define("CryptoKey", CryptoKey);

  const RSA_CONSTANTS = {
    RSA_PKCS1_PADDING: 1, RSA_NO_PADDING: 3, RSA_PKCS1_OAEP_PADDING: 4, RSA_PKCS1_PSS_PADDING: 6,
    RSA_PSS_SALTLEN_DIGEST: -1, RSA_PSS_SALTLEN_MAX_SIGN: -2, RSA_PSS_SALTLEN_AUTO: -2,
    POINT_CONVERSION_COMPRESSED: 2, POINT_CONVERSION_UNCOMPRESSED: 4, POINT_CONVERSION_HYBRID: 6,
  };
  const crypto = {
    createHash: (alg, options) => new Hash(alg, undefined, options),
    createHmac: (alg, key, options) => new Hmac(alg, key, options),
    Hash,
    Hmac,
    Cipheriv,
    Decipheriv,
    getCipherInfo,
    checkPrimeSync,
    checkPrime: (candidate, options, cb) => later(typeof options === "function" ? options : cb, () => checkPrimeSync(candidate)),
    generatePrimeSync,
    generatePrime: (size, options, cb) => {
      if (typeof options === "function") { cb = options; options = {}; }
      return later(cb, () => generatePrimeSync(size, options));
    },
    randomUUIDv7,
    Certificate,
    getFips: () => 0,
    setFips: (on) => { if (on) throw new Error("FIPS mode is not available in the IDE's scripts (pure-Rust cryptography, not a FIPS module)"); },
    secureHeapUsed: () => ({ total: 0, used: 0, utilization: NaN, min: 2 }),
    setEngine: (id) => { const e = new Error('Engine "' + id + '" was not found'); e.code = "ERR_CRYPTO_ENGINE_UNKNOWN"; throw e; },
    hash: (alg, data, enc = "hex") => new Hash(alg).update(data).digest(enc),
    getHashes: () => HASHES.concat(["RSA-MD5", "RSA-RIPEMD160", "RSA-SHA1", "RSA-SHA224", "RSA-SHA256", "RSA-SHA3-224", "RSA-SHA3-256", "RSA-SHA3-384", "RSA-SHA3-512", "RSA-SHA384", "RSA-SHA512", "RSA-SHA512/224", "RSA-SHA512/256", "RSA-SM3", "sha-1", "sha-224", "sha-256", "sha-384", "sha-512"]).sort(),
    getCiphers: () => CIPHERS.slice(),
    getCurves: () => ["prime256v1", "secp384r1", "secp521r1"],
    randomBytes,
    pseudoRandomBytes: randomBytes,
    randomFillSync,
    randomFill: (view, ...rest) => { const cb = rest.pop(); randomFillSync(view, ...rest); queueMicrotask(() => cb(null, view)); },
    randomUUID,
    randomInt,
    getRandomValues,
    timingSafeEqual,
    pbkdf2Sync,
    pbkdf2: (p, s, i, k, d, cb) => later(cb, () => pbkdf2Sync(p, s, i, k, d)),
    scryptSync,
    scrypt: (password, salt, keylen, options, cb) => {
      if (typeof options === "function") { cb = options; options = {}; }
      return later(cb, () => scryptSync(password, salt, keylen, options));
    },
    hkdfSync,
    hkdf: (digest, ikm, salt, info, keylen, cb) => later(cb, () => hkdfSync(digest, ikm, salt, info, keylen)),
    createSecretKey,
    createPrivateKey,
    createPublicKey,
    KeyObject,
    createSign: (alg) => new Sign(alg),
    createVerify: (alg) => new Verify(alg),
    Sign,
    Verify,
    sign: (alg, data, key, cb) => later(cb, () => signBytes(alg, toBytes(data), key)),
    verify: (alg, data, key, signature, cb) => later(cb, () => verifyBytes(alg, toBytes(data), key, signature)),
    publicEncrypt: (key, buffer) => rsaCrypt("publicEncrypt", 4, key, buffer),
    privateDecrypt: (key, buffer) => rsaCrypt("privateDecrypt", 4, key, buffer),
    privateEncrypt: (key, buffer) => rsaCrypt("privateEncrypt", 1, key, buffer),
    publicDecrypt: (key, buffer) => rsaCrypt("publicDecrypt", 1, key, buffer),
    generateKeyPairSync: keyPairSync,
    generateKeyPair: (type, options, cb) => {
      queueMicrotask(() => {
        let r;
        try { r = keyPairSync(type, options); } catch (e) { cb(e); return; }
        cb(null, r.publicKey, r.privateKey);
      });
    },
    generateKeySync: (type, options) => createSecretKey(native.random((options && options.length ? options.length : 256) / 8)),
    generateKey: (type, options, cb) => queueMicrotask(() => cb(null, createSecretKey(native.random((options && options.length ? options.length : 256) / 8)))),
    createCipheriv: (alg, key, iv, options) => new Cipheriv(alg, key, iv, options, false),
    createDecipheriv: (alg, key, iv, options) => new Decipheriv(alg, key, iv, options),
    createCipher: () => { throw new Error("crypto.createCipher was removed from Node.js; use createCipheriv"); },
    createDecipher: () => { throw new Error("crypto.createDecipher was removed from Node.js; use createDecipheriv"); },
    createECDH: (curve) => { if (!["prime256v1", "secp384r1", "secp521r1", "P-256", "P-384", "P-521"].includes(curve)) throw new Error("Invalid EC curve name"); return new ECDH(curve); },
    ECDH,
    diffieHellman: ({ privateKey, publicKey }) => fromB64(cryptoCall("ecdh", { private: keyJson(privateKey, "private"), public: keyJson(publicKey, "public") }).data),
    createDiffieHellman,
    getDiffieHellman,
    createDiffieHellmanGroup: getDiffieHellman,
    DiffieHellman,
    DiffieHellmanGroup,
    X509Certificate,
    webcrypto,
    subtle,
    constants: RSA_CONSTANTS,
  };
  Object.assign(crypto, RSA_CONSTANTS);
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
    // Links could point out of the collection: scripts do not make them.
    symlinkSync: (target, p) => { const e = new Error("EPERM: scripts may not create links, symlink '" + target + "' -> '" + pathOf(p) + "'"); e.code = "EPERM"; e.syscall = "symlink"; throw e; },
    linkSync: (existing, p) => { const e = new Error("EPERM: scripts may not create links, link '" + existing + "' -> '" + pathOf(p) + "'"); e.code = "EPERM"; e.syscall = "link"; throw e; },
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
  // zlib: gzip, deflate (zlib and raw) and Brotli in Rust (flate2, brotli),
  // whole buffers at a time; the streams gather their input.

  const ZC = {
    Z_NO_FLUSH: 0, Z_PARTIAL_FLUSH: 1, Z_SYNC_FLUSH: 2, Z_FULL_FLUSH: 3, Z_FINISH: 4, Z_BLOCK: 5,
    Z_OK: 0, Z_STREAM_END: 1, Z_NEED_DICT: 2, Z_ERRNO: -1, Z_STREAM_ERROR: -2, Z_DATA_ERROR: -3, Z_MEM_ERROR: -4, Z_BUF_ERROR: -5,
    Z_NO_COMPRESSION: 0, Z_BEST_SPEED: 1, Z_BEST_COMPRESSION: 9, Z_DEFAULT_COMPRESSION: -1,
    Z_FILTERED: 1, Z_HUFFMAN_ONLY: 2, Z_RLE: 3, Z_FIXED: 4, Z_DEFAULT_STRATEGY: 0,
    BROTLI_OPERATION_PROCESS: 0, BROTLI_OPERATION_FLUSH: 1, BROTLI_OPERATION_FINISH: 2, BROTLI_OPERATION_EMIT_METADATA: 3,
    BROTLI_PARAM_MODE: 0, BROTLI_MODE_GENERIC: 0, BROTLI_MODE_TEXT: 1, BROTLI_MODE_FONT: 2,
    BROTLI_PARAM_QUALITY: 1, BROTLI_MIN_QUALITY: 0, BROTLI_MAX_QUALITY: 11, BROTLI_DEFAULT_QUALITY: 11,
    BROTLI_PARAM_LGWIN: 2, BROTLI_MIN_WINDOW_BITS: 10, BROTLI_MAX_WINDOW_BITS: 24, BROTLI_DEFAULT_WINDOW: 22,
    BROTLI_PARAM_SIZE_HINT: 5,
  };
  function zrun(op, data, opts) {
    const o = opts || {};
    const params = o.params || {};
    try {
      const r = JSON.parse(native.crypto("zlib", JSON.stringify({
        op, data: b64Of(typeof data === "string" ? Buffer.from(data) : data),
        level: o.level, quality: params[ZC.BROTLI_PARAM_QUALITY], lgwin: params[ZC.BROTLI_PARAM_LGWIN],
      })));
      return fromB64(r.data);
    } catch (e) {
      const err = new Error(String((e && e.message) || e));
      err.errno = ZC.Z_DATA_ERROR;
      err.code = "Z_DATA_ERROR";
      throw err;
    }
  }
  const CRC_TABLE = (() => {
    const t = new Int32Array(256);
    for (let n = 0; n < 256; n++) {
      let c = n;
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      t[n] = c;
    }
    return t;
  })();
  const zlib = { constants: ZC, codes: { Z_OK: 0, Z_STREAM_END: 1, Z_NEED_DICT: 2, Z_ERRNO: -1, Z_STREAM_ERROR: -2, Z_DATA_ERROR: -3, Z_MEM_ERROR: -4, Z_BUF_ERROR: -5, Z_VERSION_ERROR: -6 } };
  Object.assign(zlib, ZC);
  zlib.crc32 = (data, value = 0) => {
    let c = ~value;
    for (const b of toBytes(data)) c = CRC_TABLE[(c ^ b) & 255] ^ (c >>> 8);
    return ~c >>> 0;
  };
  const ZOPS = {
    gzip: ["gzip", "Gzip"], gunzip: ["gunzip", "Gunzip"], deflate: ["deflate", "Deflate"], inflate: ["inflate", "Inflate"],
    deflateRaw: ["deflateRaw", "DeflateRaw"], inflateRaw: ["inflateRaw", "InflateRaw"], unzip: ["unzip", "Unzip"],
    brotliCompress: ["brotliCompress", "BrotliCompress"], brotliDecompress: ["brotliDecompress", "BrotliDecompress"],
  };
  for (const [name, [op, Class]] of Object.entries(ZOPS)) {
    zlib[name + "Sync"] = (data, opts) => zrun(op, data, opts);
    zlib[name] = (data, opts, cb) => {
      if (typeof opts === "function") { cb = opts; opts = {}; }
      return later(cb, () => zrun(op, data, opts));
    };
    const Z = function (opts) {
      if (!(this instanceof Z)) return new Z(opts);
      const chunks = [];
      Transform.call(this, {
        transform(chunk, enc, cb) { chunks.push(toBytes(chunk)); cb(); },
        flush(cb) {
          let out;
          try { out = zrun(op, concatBytes(chunks), opts); } catch (e) { cb(e); return; }
          cb(null, out);
        },
      });
      this.bytesWritten = 0;
    };
    Object.setPrototypeOf(Z.prototype, Transform.prototype);
    Z.prototype.flush = function (kind, cb) { if (typeof kind === "function") cb = kind; if (cb) queueMicrotask(cb); };
    Z.prototype.params = function (level, strategy, cb) { if (cb) queueMicrotask(cb); };
    Z.prototype.reset = function () {};
    Z.prototype.close = function (cb) { if (cb) queueMicrotask(cb); };
    zlib[Class] = Z;
    zlib["create" + Class] = (opts) => new Z(opts);
  }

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
    zlib: () => zlib,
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
  // Its require is kept to the collection's folders as every other one
  // (script.rs checks each module it resolves and reads).
  Module.createRequire = (file) => makeRequire(path.dirname(String(file instanceof URL ? urlModule.fileURLToPath(file) : file)), null);
  Module._cache = moduleCache;
  Module.Module = Module;
  builtins.module = () => Module;

  function notFound(e, request) {
    const err = new Error(String((e && e.message) || e));
    err.code = /Cannot find module/.test(err.message) ? "MODULE_NOT_FOUND" : "ERR_REQUIRE_FAILED";
    err.requireStack = [];
    return err;
  }

  function resolve(request, dir) {
    try {
      return JSON.parse(native.resolve(String(request), String(dir)));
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
        fn.call(m.exports, m.exports, makeRequire(dir, m), m, r.path, dir);
      }
      m.loaded = true;
    } catch (e) {
      delete moduleCache[r.path];
      throw e;
    }
    return m.exports;
  }

  // `require` for a module in `dir`. Every require — a script's, a
  // collection file's, a package's — loads only files in the collection's
  // folders (and scripts.additionalContextRoots): script.rs checks the
  // real path of each module it resolves, reads or imports.
  function makeRequire(dir, parent) {
    const req = function require(request) {
      if (typeof request !== "string" || request === "") {
        throw new TypeError("The \"id\" argument must be a non-empty string");
      }
      return load(resolve(request, dir), parent);
    };
    req.resolve = (request) => {
      const r = resolve(request, dir);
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
  // The loader's helpers stay on globalThis (the source it makes calls
  // them), but are no way out: `load` reads through the checked natives.
  define("__ideEsmValue", (kind, p) => load({ kind, path: String(p) }, null));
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

  define("require", makeRequire(cwd, null));
  define("__ideRequireFrom", (dir) => makeRequire(dir, null));
  define("__ideHost", __host);
  define("__ideAxios", axios);
})(__native);
delete globalThis.__native;
