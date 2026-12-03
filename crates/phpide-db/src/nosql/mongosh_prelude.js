// The mongosh shell in QuickJS (L-14): the shell's types and helpers, `db`
// and its collections, cursors, and printing as mongosh prints. Everything
// reaches the server as a database command through __command(db, ejson),
// which answers canonical extended JSON (or {"$error": …}).
"use strict";

var __dbName = "test";
var __out = [];
var __last = null; // the cursor `it` goes on with
var __readOnly = false;

// --- base64 (QuickJS has no atob/btoa) -------------------------------------
var __B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
function __toBase64(bytes) {
  var out = "";
  for (var i = 0; i < bytes.length; i += 3) {
    var a = bytes[i], b = bytes[i + 1], c = bytes[i + 2];
    out += __B64[a >> 2] + __B64[((a & 3) << 4) | ((b || 0) >> 4)];
    out += i + 1 < bytes.length ? __B64[((b & 15) << 2) | ((c || 0) >> 6)] : "=";
    out += i + 2 < bytes.length ? __B64[c & 63] : "=";
  }
  return out;
}
function __fromBase64(text) {
  var clean = String(text).replace(/[^A-Za-z0-9+/]/g, "");
  var bytes = [];
  for (var i = 0; i < clean.length; i += 4) {
    var n = [0, 1, 2, 3].map(function (k) {
      var at = __B64.indexOf(clean[i + k]);
      return at < 0 ? 0 : at;
    });
    bytes.push((n[0] << 2) | (n[1] >> 4));
    if (i + 2 < clean.length) bytes.push(((n[1] & 15) << 4) | (n[2] >> 2));
    if (i + 3 < clean.length) bytes.push(((n[2] & 3) << 6) | n[3]);
  }
  return bytes;
}

// --- the shell's types -----------------------------------------------------
var __oidCounter = Math.floor(Math.random() * 0xffffff);
var __oidRandom = (function () {
  var hex = "";
  for (var i = 0; i < 10; i++) hex += Math.floor(Math.random() * 16).toString(16);
  return hex;
})();
function __hex(n, width) {
  var text = n.toString(16);
  while (text.length < width) text = "0" + text;
  return text;
}

function ObjectId(hex) {
  if (!(this instanceof ObjectId)) return new ObjectId(hex);
  if (hex === undefined || hex === null) {
    __oidCounter = (__oidCounter + 1) % 0x1000000;
    hex = __hex(Math.floor(Date.now() / 1000), 8) + __oidRandom + __hex(__oidCounter, 6);
  } else if (hex instanceof ObjectId) {
    hex = hex.hex;
  }
  hex = String(hex);
  if (!/^[0-9a-fA-F]{24}$/.test(hex)) {
    throw new TypeError("ObjectId takes a string of 24 hex characters, not " + JSON.stringify(hex));
  }
  this.hex = hex.toLowerCase();
}
ObjectId.prototype.toHexString = function () { return this.hex; };
ObjectId.prototype.toString = function () { return this.hex; };
ObjectId.prototype.equals = function (other) {
  return other instanceof ObjectId && other.hex === this.hex;
};
ObjectId.prototype.getTimestamp = function () {
  return new Date(parseInt(this.hex.slice(0, 8), 16) * 1000);
};
ObjectId.prototype.__ej = function () { return { $oid: this.hex }; };
ObjectId.prototype.__show = function () { return "ObjectId('" + this.hex + "')"; };
ObjectId.prototype.toJSON = function () { return { $oid: this.hex }; };
ObjectId.createFromTime = function (seconds) {
  return new ObjectId(__hex(Math.floor(seconds), 8) + "0000000000000000");
};

function Long(value) {
  if (!(this instanceof Long)) return new Long(value);
  if (value instanceof Long) value = value.value;
  this.value = BigInt(typeof value === "number" ? Math.trunc(value) : String(value));
}
Long.prototype.valueOf = function () { return Number(this.value); };
Long.prototype.toString = function () { return this.value.toString(); };
Long.prototype.toNumber = function () { return Number(this.value); };
Long.prototype.__ej = function () { return { $numberLong: this.value.toString() }; };
Long.prototype.__show = function () { return "Long('" + this.value.toString() + "')"; };
Long.prototype.toJSON = function () { return { $numberLong: this.value.toString() }; };
Long.fromNumber = function (n) { return new Long(n); };
Long.fromString = function (s) { return new Long(s); };
var NumberLong = Long;

function Int32(value) {
  if (!(this instanceof Int32)) return new Int32(value);
  this.value = Number(value) | 0;
}
Int32.prototype.valueOf = function () { return this.value; };
Int32.prototype.toString = function () { return String(this.value); };
Int32.prototype.__ej = function () { return { $numberInt: String(this.value) }; };
Int32.prototype.__show = function () { return "Int32(" + this.value + ")"; };
var NumberInt = Int32;

function Double(value) {
  if (!(this instanceof Double)) return new Double(value);
  this.value = Number(value);
}
Double.prototype.valueOf = function () { return this.value; };
Double.prototype.__ej = function () { return { $numberDouble: __doubleText(this.value) }; };
Double.prototype.__show = function () { return "Double(" + __doubleText(this.value) + ")"; };

function Decimal128(text) {
  if (!(this instanceof Decimal128)) return new Decimal128(text);
  this.text = String(text);
}
Decimal128.prototype.valueOf = function () { return Number(this.text); };
Decimal128.prototype.toString = function () { return this.text; };
Decimal128.prototype.__ej = function () { return { $numberDecimal: this.text }; };
Decimal128.prototype.__show = function () { return "Decimal128('" + this.text + "')"; };
Decimal128.fromString = function (text) { return new Decimal128(text); };
var NumberDecimal = Decimal128;

function Binary(base64, subType) {
  if (!(this instanceof Binary)) return new Binary(base64, subType);
  this.base64 = String(base64 || "");
  this.subType = subType === undefined ? 0 : Number(subType);
}
Binary.prototype.__ej = function () {
  return { $binary: { base64: this.base64, subType: __hex(this.subType, 2) } };
};
Binary.prototype.toString = function () { return this.base64; };
Binary.prototype.hex = function () {
  return __fromBase64(this.base64).map(function (b) { return __hex(b, 2); }).join("");
};
Binary.prototype.__show = function () {
  if (this.subType === 4) {
    var h = this.hex();
    if (h.length === 32) {
      return "UUID('" + h.slice(0, 8) + "-" + h.slice(8, 12) + "-" + h.slice(12, 16) + "-" +
        h.slice(16, 20) + "-" + h.slice(20) + "')";
    }
  }
  return "Binary.createFromBase64('" + this.base64 + "', " + this.subType + ")";
};
Binary.createFromBase64 = function (base64, subType) { return new Binary(base64, subType); };
Binary.createFromHexString = function (hex, subType) {
  var bytes = [];
  for (var i = 0; i + 1 < hex.length; i += 2) bytes.push(parseInt(hex.slice(i, i + 2), 16));
  return new Binary(__toBase64(bytes), subType);
};
function BinData(subType, base64) { return new Binary(base64, subType); }
function UUID(text) {
  var hex;
  if (text === undefined) {
    hex = "";
    for (var i = 0; i < 32; i++) hex += Math.floor(Math.random() * 16).toString(16);
    hex = hex.slice(0, 12) + "4" + hex.slice(13, 16) + ((parseInt(hex[16], 16) & 3) | 8).toString(16) + hex.slice(17);
  } else {
    hex = String(text).replace(/-/g, "");
  }
  if (!/^[0-9a-fA-F]{32}$/.test(hex)) throw new TypeError("UUID takes 32 hex characters");
  return Binary.createFromHexString(hex.toLowerCase(), 4);
}

function Timestamp(t, i) {
  if (!(this instanceof Timestamp)) return new Timestamp(t, i);
  if (t && typeof t === "object") {
    i = t.i;
    t = t.t;
  }
  this.t = Number(t || 0);
  this.i = Number(i || 0);
}
Timestamp.prototype.__ej = function () { return { $timestamp: { t: this.t, i: this.i } }; };
Timestamp.prototype.__show = function () { return "Timestamp({ t: " + this.t + ", i: " + this.i + " })"; };

function __Key(max) { this.max = max; }
__Key.prototype.__ej = function () { return this.max ? { $maxKey: 1 } : { $minKey: 1 }; };
__Key.prototype.__show = function () { return this.max ? "MaxKey()" : "MinKey()"; };
function MinKey() { return new __Key(false); }
function MaxKey() { return new __Key(true); }

function ISODate(text) {
  if (text === undefined) return new Date();
  var date = new Date(text);
  if (isNaN(date.getTime())) throw new TypeError("ISODate: not a date: " + JSON.stringify(text));
  return date;
}

// --- extended JSON ---------------------------------------------------------
function __doubleText(n) {
  if (Number.isNaN(n)) return "NaN";
  if (n === Infinity) return "Infinity";
  if (n === -Infinity) return "-Infinity";
  var text = String(n);
  return /[.eE]/.test(text) ? text : text + ".0";
}

function __toEJ(value) {
  if (value === null || value === undefined) return null;
  switch (typeof value) {
    case "number":
      if (Number.isInteger(value) && value >= -2147483648 && value <= 2147483647 && !Object.is(value, -0)) {
        return { $numberInt: String(value) };
      }
      return { $numberDouble: __doubleText(value) };
    case "bigint":
      return { $numberLong: value.toString() };
    case "string":
    case "boolean":
      return value;
    case "function":
      throw new TypeError("a function is not a value MongoDB stores");
  }
  if (value instanceof Date) return { $date: { $numberLong: String(value.getTime()) } };
  if (value instanceof RegExp) {
    var flags = value.flags.split("").filter(function (f) { return "imsux".indexOf(f) >= 0; });
    return { $regularExpression: { pattern: value.source, options: flags.sort().join("") } };
  }
  if (typeof value.__ej === "function") return value.__ej();
  if (Array.isArray(value)) return value.map(__toEJ);
  var out = {};
  Object.keys(value).forEach(function (key) {
    if (value[key] !== undefined) out[key] = __toEJ(value[key]);
  });
  return out;
}

function __fromEJ(value) {
  if (value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) return value.map(__fromEJ);
  var keys = Object.keys(value);
  if (keys.length >= 1 && keys[0][0] === "$") {
    var v = value[keys[0]];
    switch (keys[0]) {
      case "$oid": return new ObjectId(v);
      case "$date":
        if (v && typeof v === "object") return new Date(Number(v.$numberLong));
        return new Date(typeof v === "string" ? Date.parse(v) : v);
      case "$numberInt": return Number(v);
      case "$numberDouble": return Number(v);
      case "$numberLong": return new Long(v);
      case "$numberDecimal": return new Decimal128(v);
      case "$binary":
        if (v && typeof v === "object") return new Binary(v.base64, parseInt(v.subType, 16));
        return new Binary(v, parseInt(value.$type || "0", 16));
      case "$regularExpression":
        return new RegExp(v.pattern, v.options.replace(/[^gimsuy]/g, ""));
      case "$timestamp": return new Timestamp(v);
      case "$minKey": return MinKey();
      case "$maxKey": return MaxKey();
      case "$symbol": return v;
      case "$code": return v;
      case "$undefined": return undefined;
    }
  }
  var out = {};
  keys.forEach(function (key) { out[key] = __fromEJ(value[key]); });
  return out;
}

// --- errors and commands ---------------------------------------------------
function MongoServerError(message, code) {
  var error = new Error(message);
  error.name = "MongoServerError";
  if (code !== undefined) error.code = code;
  return error;
}

function __run(dbName, command) {
  var answer = JSON.parse(__command(dbName, JSON.stringify(__toEJ(command))));
  if (answer && answer.$error !== undefined) throw MongoServerError(answer.$error, answer.$code);
  var reply = __fromEJ(answer);
  if (reply && reply.writeErrors && reply.writeErrors.length) {
    var first = reply.writeErrors[0];
    throw MongoServerError(first.errmsg, first.code);
  }
  if (reply && reply.writeConcernError) {
    throw MongoServerError(reply.writeConcernError.errmsg, reply.writeConcernError.code);
  }
  return reply;
}

// --- cursors ---------------------------------------------------------------
function Cursor(db, coll, command, kind) {
  this.__db = db;
  this.__coll = coll;
  this.__command = command;
  this.__kind = kind; // "find" | "aggregate" | "list"
  this.__buffer = null;
  this.__id = null;
  this.__ns = null;
  this.__done = false;
  this.__shown = 0;
}
Cursor.prototype.__open = function () {
  if (this.__buffer !== null) return;
  var reply = __run(this.__db, this.__command);
  this.__buffer = reply.cursor.firstBatch;
  this.__id = reply.cursor.id;
  this.__ns = reply.cursor.ns;
  this.__done = Number(this.__id) === 0;
};
Cursor.prototype.__more = function () {
  if (this.__done) return false;
  var collection = this.__ns ? this.__ns.slice(this.__ns.indexOf(".") + 1) : this.__coll;
  var reply = __run(this.__db, { getMore: this.__id, collection: collection });
  this.__buffer = this.__buffer.concat(reply.cursor.nextBatch);
  this.__id = reply.cursor.id;
  this.__done = Number(this.__id) === 0;
  return true;
};
Cursor.prototype.__opened = function (what) {
  if (this.__buffer !== null) throw new Error("the cursor was read already: " + what + " goes before reading it");
  return this;
};
Cursor.prototype.__set = function (key, value) {
  this.__opened(key);
  this.__command[key] = value;
  return this;
};
Cursor.prototype.sort = function (s) { return this.__set("sort", s); };
Cursor.prototype.skip = function (n) { return this.__set("skip", n); };
Cursor.prototype.limit = function (n) { return n ? this.__set("limit", Math.abs(n)) : this; };
Cursor.prototype.projection = function (p) { return this.__set("projection", p); };
Cursor.prototype.project = Cursor.prototype.projection;
Cursor.prototype.hint = function (h) { return this.__set("hint", h); };
Cursor.prototype.collation = function (c) { return this.__set("collation", c); };
Cursor.prototype.comment = function (c) { return this.__set("comment", c); };
Cursor.prototype.maxTimeMS = function (ms) { return this.__set("maxTimeMS", ms); };
Cursor.prototype.batchSize = function (n) {
  if (this.__kind === "find") return this.__set("batchSize", n);
  this.__opened("batchSize");
  this.__command.cursor = { batchSize: n };
  return this;
};
Cursor.prototype.pretty = function () { return this; };
Cursor.prototype.hasNext = function () {
  this.__open();
  while (this.__buffer.length === 0 && this.__more()) {}
  return this.__buffer.length > 0;
};
Cursor.prototype.next = function () {
  if (!this.hasNext()) return null;
  return this.__buffer.shift();
};
Cursor.prototype.tryNext = Cursor.prototype.next;
Cursor.prototype.toArray = function () {
  var all = [];
  while (this.hasNext()) all.push(this.next());
  return all;
};
Cursor.prototype.forEach = function (each) {
  while (this.hasNext()) {
    if (each(this.next()) === false) break;
  }
};
Cursor.prototype.map = function (f) { return this.toArray().map(f); };
Cursor.prototype.itcount = function () {
  var n = 0;
  while (this.hasNext()) { this.next(); n++; }
  return n;
};
Cursor.prototype.count = function () {
  if (this.__kind !== "find") return this.itcount();
  var c = this.__command;
  var options = {};
  if (c.limit) options.limit = c.limit;
  if (c.skip) options.skip = c.skip;
  return new Collection(this.__db, this.__coll).countDocuments(c.filter || {}, options);
};
Cursor.prototype.size = Cursor.prototype.count;
Cursor.prototype.close = function () {
  if (!this.__done && this.__id !== null) {
    try {
      __run(this.__db, { killCursors: this.__coll, cursors: [this.__id] });
    } catch (e) {}
  }
  this.__done = true;
  this.__buffer = [];
};
Cursor.prototype.isExhausted = function () { return !this.hasNext(); };
Cursor.prototype.explain = function (verbosity) {
  var command = {};
  Object.keys(this.__command).forEach(function (k) { command[k] = this.__command[k]; }, this);
  if (command.cursor && this.__kind === "find") delete command.cursor;
  return __run(this.__db, { explain: command, verbosity: verbosity || "queryPlanner" });
};
// The next 20 documents, as mongosh prints a cursor.
Cursor.prototype.__print = function () {
  var page = [];
  while (page.length < 20 && this.hasNext()) page.push(this.next());
  __last = this;
  if (page.length === 0) return this.__shown ? "no cursor" : "";
  this.__shown += page.length;
  var text = __show(page, 0);
  if (this.hasNext()) text += '\nType "it" for more';
  return text;
};

// --- collections -----------------------------------------------------------
function Collection(db, name) {
  this.__db = db;
  this.__name = name;
}
Collection.prototype.getName = function () { return this.__name; };
Collection.prototype.getFullName = function () { return this.__db + "." + this.__name; };
Collection.prototype.toString = function () { return this.__db + "." + this.__name; };
Collection.prototype.__show = function () { return this.__db + "." + this.__name; };
Collection.prototype.getDB = function () { return __database(this.__db); };
Collection.prototype.find = function (filter, projection, options) {
  var command = { find: this.__name, filter: filter || {} };
  if (projection) command.projection = projection;
  if (options) Object.keys(options).forEach(function (k) { command[k] = options[k]; });
  return new Cursor(this.__db, this.__name, command, "find");
};
Collection.prototype.findOne = function (filter, projection, options) {
  var cursor = this.find(filter, projection, options).limit(1);
  cursor.__command.singleBatch = true;
  return cursor.hasNext() ? cursor.next() : null;
};
Collection.prototype.aggregate = function (pipeline, options) {
  if (!Array.isArray(pipeline)) pipeline = Array.prototype.slice.call(arguments), options = undefined;
  var command = { aggregate: this.__name, pipeline: pipeline, cursor: {} };
  if (options) Object.keys(options).forEach(function (k) {
    if (k === "batchSize") command.cursor = { batchSize: options[k] };
    else command[k] = options[k];
  });
  return new Cursor(this.__db, this.__name, command, "aggregate");
};
function __withId(doc) {
  if (doc === null || typeof doc !== "object" || Array.isArray(doc)) {
    throw new TypeError("a document must be an object");
  }
  if (doc._id !== undefined) return doc;
  var copy = { _id: new ObjectId() };
  Object.keys(doc).forEach(function (k) { copy[k] = doc[k]; });
  return copy;
}
Collection.prototype.insertOne = function (doc, options) {
  var withId = __withId(doc);
  var command = { insert: this.__name, documents: [withId] };
  if (options && options.writeConcern) command.writeConcern = options.writeConcern;
  __run(this.__db, command);
  return { acknowledged: true, insertedId: withId._id };
};
Collection.prototype.insertMany = function (docs, options) {
  var withIds = docs.map(__withId);
  var command = { insert: this.__name, documents: withIds, ordered: !(options && options.ordered === false) };
  __run(this.__db, command);
  var ids = {};
  withIds.forEach(function (d, i) { ids[i] = d._id; });
  return { acknowledged: true, insertedIds: ids };
};
Collection.prototype.insert = function (docs) {
  return Array.isArray(docs) ? this.insertMany(docs) : this.insertOne(docs);
};
Collection.prototype.__update = function (filter, update, options, multi) {
  options = options || {};
  var statement = { q: filter || {}, u: update, multi: multi, upsert: !!options.upsert };
  ["arrayFilters", "collation", "hint"].forEach(function (k) {
    if (options[k] !== undefined) statement[k] = options[k];
  });
  var reply = __run(this.__db, { update: this.__name, updates: [statement] });
  var upserted = reply.upserted && reply.upserted.length ? reply.upserted[0]._id : null;
  return {
    acknowledged: true,
    insertedId: upserted,
    matchedCount: Number(reply.n) - (upserted === null ? 0 : 1),
    modifiedCount: Number(reply.nModified || 0),
    upsertedCount: upserted === null ? 0 : 1,
  };
};
Collection.prototype.updateOne = function (f, u, o) { return this.__update(f, u, o, false); };
Collection.prototype.updateMany = function (f, u, o) { return this.__update(f, u, o, true); };
Collection.prototype.replaceOne = function (filter, doc, options) {
  if (Object.keys(doc).some(function (k) { return k[0] === "$"; })) {
    throw new TypeError("replaceOne takes a document, not update operators");
  }
  return this.__update(filter, doc, options, false);
};
Collection.prototype.update = function (filter, update, options) {
  options = options || {};
  return this.__update(filter, update, options, !!options.multi);
};
Collection.prototype.__delete = function (filter, one, options) {
  var statement = { q: filter || {}, limit: one ? 1 : 0 };
  if (options && options.collation) statement.collation = options.collation;
  var reply = __run(this.__db, { delete: this.__name, deletes: [statement] });
  return { acknowledged: true, deletedCount: Number(reply.n) };
};
Collection.prototype.deleteOne = function (f, o) { return this.__delete(f, true, o); };
Collection.prototype.deleteMany = function (f, o) { return this.__delete(f, false, o); };
Collection.prototype.remove = function (filter, justOne) {
  var one = justOne === true || (justOne && justOne.justOne);
  return this.__delete(filter, one);
};
Collection.prototype.__findAndModify = function (command) {
  command.findAndModify = this.__name;
  return __run(this.__db, command).value;
};
Collection.prototype.findOneAndUpdate = function (filter, update, options) {
  options = options || {};
  return this.__findAndModify({
    query: filter || {}, update: update, upsert: !!options.upsert, sort: options.sort,
    fields: options.projection, arrayFilters: options.arrayFilters,
    new: options.returnDocument === "after" || options.returnNewDocument === true,
  });
};
Collection.prototype.findOneAndReplace = Collection.prototype.findOneAndUpdate;
Collection.prototype.findOneAndDelete = function (filter, options) {
  options = options || {};
  return this.__findAndModify({ query: filter || {}, remove: true, sort: options.sort, fields: options.projection });
};
Collection.prototype.findAndModify = function (spec) {
  var command = {};
  Object.keys(spec).forEach(function (k) { command[k] = spec[k]; });
  return this.__findAndModify(command);
};
Collection.prototype.countDocuments = function (filter, options) {
  options = options || {};
  var pipeline = [{ $match: filter || {} }];
  if (options.skip) pipeline.push({ $skip: options.skip });
  if (options.limit) pipeline.push({ $limit: options.limit });
  pipeline.push({ $group: { _id: 1, n: { $sum: 1 } } });
  var rows = this.aggregate(pipeline).toArray();
  return rows.length ? Number(rows[0].n) : 0;
};
Collection.prototype.estimatedDocumentCount = function () {
  return Number(__run(this.__db, { count: this.__name }).n);
};
Collection.prototype.count = function (filter, options) {
  var command = { count: this.__name, query: filter || {} };
  if (options) Object.keys(options).forEach(function (k) { command[k] = options[k]; });
  return Number(__run(this.__db, command).n);
};
Collection.prototype.distinct = function (key, filter, options) {
  var command = { distinct: this.__name, key: key, query: filter || {} };
  if (options) Object.keys(options).forEach(function (k) { command[k] = options[k]; });
  return __run(this.__db, command).values;
};
function __indexName(keys) {
  return Object.keys(keys).map(function (k) { return k + "_" + keys[k]; }).join("_");
}
Collection.prototype.createIndexes = function (list, options) {
  var indexes = list.map(function (keys) {
    var spec = { key: keys, name: __indexName(keys) };
    if (options) Object.keys(options).forEach(function (k) { spec[k] = options[k]; });
    return spec;
  });
  __run(this.__db, { createIndexes: this.__name, indexes: indexes });
  return indexes.map(function (i) { return i.name; });
};
Collection.prototype.createIndex = function (keys, options) {
  return this.createIndexes([keys], options)[0];
};
Collection.prototype.ensureIndex = Collection.prototype.createIndex;
Collection.prototype.getIndexes = function () {
  return new Cursor(this.__db, this.__name, { listIndexes: this.__name, cursor: {} }, "list").toArray();
};
Collection.prototype.getIndexKeys = function () {
  return this.getIndexes().map(function (i) { return i.key; });
};
Collection.prototype.dropIndex = function (index) {
  return __run(this.__db, { dropIndexes: this.__name, index: index });
};
Collection.prototype.dropIndexes = function (indexes) {
  return __run(this.__db, { dropIndexes: this.__name, index: indexes === undefined ? "*" : indexes });
};
Collection.prototype.drop = function () {
  try {
    __run(this.__db, { drop: this.__name });
    return true;
  } catch (e) {
    if (e.code === 26) return false; // NamespaceNotFound
    throw e;
  }
};
Collection.prototype.renameCollection = function (name, dropTarget) {
  return __run("admin", {
    renameCollection: this.__db + "." + this.__name,
    to: this.__db + "." + name,
    dropTarget: !!dropTarget,
  });
};
Collection.prototype.stats = function () { return __run(this.__db, { collStats: this.__name }); };
Collection.prototype.bulkWrite = function (operations, options) {
  var result = { acknowledged: true, insertedCount: 0, matchedCount: 0, modifiedCount: 0, deletedCount: 0, upsertedCount: 0, insertedIds: {}, upsertedIds: {} };
  var self = this;
  operations.forEach(function (op, index) {
    var kind = Object.keys(op)[0];
    var spec = op[kind];
    var r;
    switch (kind) {
      case "insertOne":
        r = self.insertOne(spec.document);
        result.insertedCount++;
        result.insertedIds[index] = r.insertedId;
        return;
      case "updateOne": r = self.updateOne(spec.filter, spec.update, spec); break;
      case "updateMany": r = self.updateMany(spec.filter, spec.update, spec); break;
      case "replaceOne": r = self.replaceOne(spec.filter, spec.replacement, spec); break;
      case "deleteOne": result.deletedCount += self.deleteOne(spec.filter).deletedCount; return;
      case "deleteMany": result.deletedCount += self.deleteMany(spec.filter).deletedCount; return;
      default: throw new TypeError("unknown bulkWrite operation " + kind);
    }
    result.matchedCount += r.matchedCount;
    result.modifiedCount += r.modifiedCount;
    if (r.upsertedCount) {
      result.upsertedCount++;
      result.upsertedIds[index] = r.insertedId;
    }
  });
  return result;
};

// --- databases -------------------------------------------------------------
function Database(name) { this.__name = name; }
Database.prototype.getName = function () { return this.__name; };
Database.prototype.toString = function () { return this.__name; };
Database.prototype.__show = function () { return this.__name; };
Database.prototype.getCollection = function (name) { return new Collection(this.__name, String(name)); };
Database.prototype.getSiblingDB = function (name) { return __database(String(name)); };
Database.prototype.getMongo = function () { return { getDB: function (n) { return __database(n); } }; };
Database.prototype.runCommand = function (command) {
  if (typeof command === "string") {
    var named = {};
    named[command] = 1;
    command = named;
  }
  return __run(this.__name, command);
};
Database.prototype.adminCommand = function (command) {
  return __database("admin").runCommand(command);
};
Database.prototype.getCollectionInfos = function (filter, options) {
  var command = { listCollections: 1, filter: filter || {}, cursor: {} };
  if (options && options.nameOnly) command.nameOnly = true;
  return new Cursor(this.__name, "$cmd.listCollections", command, "list").toArray();
};
Database.prototype.getCollectionNames = function () {
  return this.getCollectionInfos({}, { nameOnly: true })
    .map(function (c) { return c.name; })
    .sort();
};
Database.prototype.createCollection = function (name, options) {
  var command = { create: name };
  if (options) Object.keys(options).forEach(function (k) { command[k] = options[k]; });
  return __run(this.__name, command);
};
Database.prototype.createView = function (name, source, pipeline, options) {
  var command = { create: name, viewOn: source, pipeline: pipeline || [] };
  if (options) Object.keys(options).forEach(function (k) { command[k] = options[k]; });
  return __run(this.__name, command);
};
Database.prototype.dropDatabase = function () { return __run(this.__name, { dropDatabase: 1 }); };
Database.prototype.stats = function () { return __run(this.__name, { dbStats: 1 }); };
Database.prototype.serverStatus = function () { return __run("admin", { serverStatus: 1 }); };
Database.prototype.version = function () { return __run("admin", { buildInfo: 1 }).version; };
Database.prototype.hello = function () { return __run("admin", { hello: 1 }); };
Database.prototype.isMaster = Database.prototype.hello;
Database.prototype.currentOp = function () { return __run("admin", { currentOp: 1 }); };
Database.prototype.killOp = function (op) { return __run("admin", { killOp: 1, op: op }); };
Database.prototype.aggregate = function (pipeline, options) {
  var command = { aggregate: 1, pipeline: pipeline, cursor: {} };
  if (options) Object.keys(options).forEach(function (k) { command[k] = options[k]; });
  return new Cursor(this.__name, "$cmd.aggregate", command, "aggregate");
};

// `db.users` is the collection users; the database's own methods first.
function __database(name) {
  return new Proxy(new Database(name), {
    get: function (target, key) {
      if (typeof key !== "string" || key in target) return target[key];
      if (key === "toJSON" || key === "then") return undefined;
      return target.getCollection(key);
    },
  });
}

// --- printing as mongosh prints --------------------------------------------
function __quote(text) {
  return "'" + String(text).replace(/\\/g, "\\\\").replace(/'/g, "\\'").replace(/\n/g, "\\n")
    .replace(/\r/g, "\\r").replace(/\t/g, "\\t") + "'";
}
function __show(value, indent) {
  indent = indent || 0;
  if (value === undefined) return "undefined";
  if (value === null) return "null";
  switch (typeof value) {
    case "string": return __quote(value);
    case "number": return Object.is(value, -0) ? "-0" : String(value);
    case "bigint": return value.toString() + "n";
    case "boolean": return String(value);
    case "function": return "[Function: " + (value.name || "anonymous") + "]";
    case "symbol": return value.toString();
  }
  if (value instanceof Date) {
    return isNaN(value.getTime()) ? "Invalid Date" : "ISODate('" + value.toISOString() + "')";
  }
  if (value instanceof RegExp) return String(value);
  if (value instanceof Error) return (value.name || "Error") + ": " + value.message;
  if (typeof value.__show === "function") return value.__show();
  if (value instanceof Cursor) return "Cursor";
  if (indent > 40) return Array.isArray(value) ? "[Array]" : "[Object]";
  var pad = "";
  for (var p = 0; p < indent; p++) pad += " ";
  var items;
  var open, close;
  if (Array.isArray(value)) {
    if (value.length === 0) return "[]";
    items = value.map(function (item) { return __show(item, indent + 2); });
    open = "[";
    close = "]";
  } else {
    var keys = Object.keys(value);
    if (keys.length === 0) return "{}";
    items = keys.map(function (key) {
      var name = /^[A-Za-z_$][\w$]*$/.test(key) ? key : __quote(key);
      return name + ": " + __show(value[key], indent + 2);
    });
    open = "{";
    close = "}";
  }
  var line = open + " " + items.join(", ") + " " + close;
  if (line.length + indent <= 72 && line.indexOf("\n") < 0) return line;
  return open + "\n" + items.map(function (item) { return pad + "  " + item; }).join(",\n") + "\n" + pad + close;
}

function print() {
  __out.push(Array.prototype.map.call(arguments, function (a) {
    return typeof a === "string" ? a : __show(a, 0);
  }).join(" "));
}
function printjson(value) { __out.push(__show(value, 0)); }
var console = { log: print, info: print, warn: print, error: print, debug: print };
var EJSON = {
  stringify: function (value, replacer, space) { return JSON.stringify(__toEJ(value), replacer, space); },
  parse: function (text) { return __fromEJ(JSON.parse(text)); },
  serialize: __toEJ,
  deserialize: __fromEJ,
};
function sleep(ms) {
  var until = Date.now() + ms;
  while (Date.now() < until) {}
}

// --- the shell's own commands (use, show, it) ------------------------------
function __Text(text) { this.text = text; }
// `use` and `show` print where they are, as mongosh does.
function __use(name) {
  __dbName = String(name);
  db = __database(__dbName);
  __out.push("switched to db " + __dbName);
}
function __showCommand(what) {
  var shown = __showValue(what);
  if (shown instanceof __Text) __out.push(shown.text);
  else if (shown instanceof Cursor) __out.push(shown.__print());
  else __out.push(__show(shown, 0));
}
function __showValue(what) {
  switch (what) {
    case "dbs":
    case "databases": {
      var list = __run("admin", { listDatabases: 1 }).databases;
      var width = list.reduce(function (w, d) { return Math.max(w, d.name.length); }, 0);
      return new __Text(list.map(function (d) {
        var name = d.name;
        while (name.length < width) name += " ";
        var size = Number(d.sizeOnDisk);
        var unit = size >= 1 << 30 ? [size / (1 << 30), "GiB"] : size >= 1 << 20 ? [size / (1 << 20), "MiB"] : [size / 1024, "KiB"];
        return name + "  " + unit[0].toFixed(2) + " " + unit[1];
      }).join("\n"));
    }
    case "collections":
    case "tables":
      return new __Text(db.getCollectionNames().join("\n"));
    case "users":
      return __run(__dbName, { usersInfo: 1 }).users;
    case "roles":
      return __run(__dbName, { rolesInfo: 1 }).roles;
    case "profile":
      return db.getCollection("system.profile").find().sort({ ts: -1 }).limit(5);
  }
  throw new Error("show " + what + ": not a shell command (dbs, collections, users, roles, profile)");
}
function __it() {
  if (__last === null) return new __Text("no cursor");
  return __last;
}

// Lines that are shell commands, and `let`/`const` at the top made `var`
// (they stay for the next command, as in mongosh).
function __prepare(code) {
  var lines = code.split("\n");
  var depth = 0;
  var quote = null;
  for (var n = 0; n < lines.length; n++) {
    var line = lines[n];
    if (depth === 0 && quote === null) {
      var trimmed = line.trim().replace(/;$/, "").trim();
      var m;
      if ((m = /^use\s+(\S+)$/.exec(trimmed))) {
        lines[n] = "__use(" + JSON.stringify(m[1]) + ");";
        continue;
      }
      if ((m = /^show\s+(\w+)$/.exec(trimmed))) {
        lines[n] = "__showCommand(" + JSON.stringify(m[1]) + ");";
        continue;
      }
      if (trimmed === "it") {
        lines[n] = "__it();";
        continue;
      }
      if (trimmed === "exit" || trimmed === "quit" || trimmed === "exit()" || trimmed === "quit()") {
        lines[n] = "";
        continue;
      }
      lines[n] = line.replace(/^(\s*)(?:let|const)(\s)/, "$1var$2");
    }
    for (var i = 0; i < line.length; i++) {
      var c = line[i];
      if (quote !== null) {
        if (c === "\\") i++;
        else if (c === quote) quote = null;
        continue;
      }
      if (c === "/" && line[i + 1] === "/") break;
      if (c === "'" || c === '"' || c === "`") quote = c;
      else if (c === "{" || c === "(" || c === "[") depth++;
      else if (c === "}" || c === ")" || c === "]") depth = Math.max(0, depth - 1);
    }
    if (quote === "'" || quote === '"') quote = null;
  }
  // An `await` before a call reads the same here: everything is synchronous.
  return lines.join("\n").replace(/\bawait\s+/g, "");
}

function __finish(value) {
  var text;
  if (value instanceof __Text) text = value.text;
  else if (value instanceof Cursor) text = value.__print();
  else if (value === undefined) text = "";
  else text = __show(value, 0);
  if (text !== "") __out.push(text);
  var out = __out.join("\n");
  __out = [];
  return out;
}

function __eval(code, readOnly) {
  __readOnly = readOnly;
  __out = [];
  try {
    var value = (0, eval)(__prepare(code));
    return __finish(value);
  } catch (e) {
    var shown = e && e.message !== undefined ? (e.name && e.name !== "Error" ? e.name + ": " : "") + e.message : String(e);
    __out.push("error: " + shown);
    return __finish(undefined);
  }
}

var db = __database(__dbName);
