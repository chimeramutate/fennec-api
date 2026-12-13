// The Postman sandbox, as far as Portix goes. `__in` holds { variables,
// request, response, status }; `__out()` hands back what scripts changed.
var __vars = __in.variables;
var __req = __in.request;
var __res = __in.response;
var __tests = [];
var __console = [];
var tests = {};

var __fmt = function (v) {
  if (typeof v === 'string') return "'" + v + "'";
  if (v === undefined) return 'undefined';
  if (typeof v === 'function') return '[Function]';
  if (typeof v === 'number' && isNaN(v)) return 'NaN';
  return JSON.stringify(v);
};
var __text = function (e) { return e instanceof Error ? e.message : String(e); };
var __deq = function (a, b) {
  if (a === b) return true;
  if (!a || !b || typeof a !== 'object' || typeof b !== 'object' || Array.isArray(a) !== Array.isArray(b)) return false;
  var ka = Object.keys(a), kb = Object.keys(b);
  return ka.length === kb.length && ka.every(function (k) { return __deq(a[k], b[k]); });
};
var __low = function (s) { return String(s).toLowerCase(); };

// Portix has one variable scope: the collection's.
var __scope = {
  get: function (k) { var v = __vars.find(function (x) { return x.key === k && x.on; }); return v ? v.value : undefined; },
  set: function (k, v) {
    var x = __vars.find(function (x) { return x.key === k; });
    if (x) { x.value = String(v); x.on = true; } else __vars.push({ key: String(k), value: String(v), on: true });
  },
  unset: function (k) { var i = __vars.findIndex(function (x) { return x.key === k; }); if (i >= 0) __vars.splice(i, 1); },
  has: function (k) { return __vars.some(function (x) { return x.key === k && x.on; }); },
  clear: function () { __vars.length = 0; },
  toObject: function () { var o = {}; __vars.forEach(function (x) { if (x.on) o[x.key] = x.value; }); return o; },
  replaceIn: function (t) {
    return String(t).replace(/\{\{\s*([^}]+?)\s*\}\}/g, function (m, k) {
      if (__scope.has(k)) return __scope.get(k);
      var d = (__in.dynamic || {})[k];
      if (d === undefined) d = __dynamic(k);
      return d === undefined ? m : d;
    });
  },
};

// CryptoJS, as far as Postman scripts use it: hashes, HMACs and the Hex,
// Base64 and Utf8 encodings. Bytes are hex inside; Rust does the work.
function __Words(hex) { this.hex = hex; this.sigBytes = hex.length / 2; }
__Words.prototype.toString = function (enc) { return (enc || CryptoJS.enc.Hex).stringify(this); };
var __bytes = function (v) { return v instanceof __Words ? v.hex : __crypto('utf8', String(v)); };
var __latin1 = function (s) {
  return Array.prototype.map.call(String(s), function (c) {
    var n = c.charCodeAt(0);
    if (n > 255) throw new Error('The string has characters outside Latin1');
    return (n < 16 ? '0' : '') + n.toString(16);
  }).join('');
};
var __unlatin1 = function (hex) { var o = ''; for (var i = 0; i < hex.length; i += 2) o += String.fromCharCode(parseInt(hex.slice(i, i + 2), 16)); return o; };
var CryptoJS = {
  enc: {
    Hex: { stringify: function (w) { return w.hex; }, parse: function (s) { return new __Words(String(s).toLowerCase()); } },
    Base64: { stringify: function (w) { return __crypto('b64', w.hex); }, parse: function (s) { return new __Words(__crypto('b64dec', String(s))); } },
    Utf8: { stringify: function (w) { return __crypto('utf8dec', w.hex); }, parse: function (s) { return new __Words(__crypto('utf8', String(s))); } },
    Latin1: { stringify: function (w) { return __unlatin1(w.hex); }, parse: function (s) { return new __Words(__latin1(s)); } },
  },
};
['MD5', 'SHA1', 'SHA224', 'SHA256', 'SHA384', 'SHA512'].forEach(function (a) {
  var name = a.toLowerCase();
  CryptoJS[a] = function (m) { return new __Words(__crypto(name, __bytes(m))); };
  CryptoJS['Hmac' + a] = function (m, k) { return new __Words(__crypto('hmac-' + name, __bytes(m), __bytes(k))); };
});
var btoa = function (s) { return __crypto('b64', __latin1(s)); };
var atob = function (s) { return __unlatin1(__crypto('b64dec', String(s))); };
var __uuid = function () { return __dynamic('$guid'); };
var require = function (name) {
  var mods = { 'crypto-js': CryptoJS, uuid: { v4: __uuid }, atob: atob, btoa: btoa };
  if (Object.prototype.hasOwnProperty.call(mods, name)) return mods[name];
  throw new Error("require('" + name + "') is not in Portix; crypto-js, uuid, atob and btoa are");
};

// The request's address in parts. The query stays as written, {{variables}} and all.
var __parts = function () {
  var u = __req.url, h = u.indexOf('#'), frag = h >= 0 ? u.slice(h) : '';
  if (h >= 0) u = u.slice(0, h);
  var q = u.indexOf('?'), base = q >= 0 ? u.slice(0, q) : u;
  var m = /^([a-zA-Z][\w+.-]*):\/\/([^\/]*)(.*)$/.exec(base) || /^()([^\/]*)(.*)$/.exec(base);
  return { base: base, query: q >= 0 ? u.slice(q + 1) : '', frag: frag, protocol: m[1], host: m[2], path: m[3] || '/' };
};
var __qlist = function () {
  var q = __parts().query;
  return q ? q.split('&').map(function (p) { var i = p.indexOf('='); return i < 0 ? { key: p, value: null } : { key: p.slice(0, i), value: p.slice(i + 1) }; }) : [];
};
var __setQuery = function (list) {
  var p = __parts(), qs = list.map(function (x) { return x.value === null || x.value === undefined ? x.key : x.key + '=' + x.value; }).join('&');
  __req.url = p.base + (qs ? '?' + qs : '') + p.frag;
};
var __query = {
  all: function () { return __qlist(); },
  get: function (k) { var x = __qlist().find(function (x) { return x.key === k; }); return x ? x.value : undefined; },
  has: function (k) { return __qlist().some(function (x) { return x.key === k; }); },
  toObject: function () { var o = {}; __qlist().forEach(function (x) { o[x.key] = x.value; }); return o; },
  add: function (x) { __setQuery(__qlist().concat([{ key: String(x.key), value: x.value === undefined ? null : String(x.value) }])); },
  upsert: function (x) {
    var list = __qlist(), at = list.find(function (y) { return y.key === x.key; });
    if (at) { at.value = x.value === undefined ? null : String(x.value); __setQuery(list); } else __query.add(x);
  },
  remove: function (k) { __setQuery(__qlist().filter(function (x) { return x.key !== k; })); },
  toString: function () { return __parts().query; },
};

// Cookies an answer set, by name.
var __cookies = function (headers) {
  var o = {};
  headers.forEach(function (h) {
    if (__low(h[0]) !== 'set-cookie') return;
    var pair = String(h[1]).split(';')[0], i = pair.indexOf('=');
    if (i > 0) o[pair.slice(0, i).trim()] = pair.slice(i + 1).trim();
  });
  return { get: function (n) { return o[n]; }, has: function (n) { return n in o; }, toObject: function () { return o; } };
};

var __headers = {
  get: function (n) { var h = __req.headers.find(function (h) { return h.on && __low(h.key) === __low(n); }); return h ? h.value : undefined; },
  has: function (n) { return __headers.get(n) !== undefined; },
  add: function (h) { __req.headers.push({ key: String(h.key), value: String(h.value), on: true }); },
  upsert: function (h) {
    var x = __req.headers.find(function (x) { return __low(x.key) === __low(h.key); });
    if (x) { x.value = String(h.value); x.on = true; } else __headers.add(h);
  },
  remove: function (n) { __req.headers = __req.headers.filter(function (h) { return __low(h.key) !== __low(n); }); },
  toObject: function () { var o = {}; __req.headers.forEach(function (h) { if (h.on) o[h.key] = h.value; }); return o; },
};

class __Assertion {
  constructor(v) { this.v = v; this.n = false; this.d = false; }
  get not() { this.n = !this.n; return this; }
  get deep() { this.d = true; return this; }
  check(ok, phrase, extra) {
    if (!!ok === this.n) throw new Error('expected ' + __fmt(this.v) + ' to ' + (this.n ? 'not ' : '') + phrase + (extra || ''));
    return this;
  }
  equal(x) { return this.check(this.d ? __deq(this.v, x) : this.v === x, (this.d ? 'deeply equal ' : 'equal ') + __fmt(x)); }
  equals(x) { return this.equal(x); }
  eq(x) { return this.equal(x); }
  eql(x) { return this.check(__deq(this.v, x), 'deeply equal ' + __fmt(x)); }
  a(type) {
    var t = this.v === null ? 'null' : Array.isArray(this.v) ? 'array' : typeof this.v;
    return this.check(t === __low(type), 'be ' + (/^[aeiou]/i.test(type) ? 'an ' : 'a ') + type);
  }
  an(type) { return this.a(type); }
  include(x) {
    var v = this.v, ok;
    if (typeof v === 'string') ok = v.indexOf(x) >= 0;
    else if (Array.isArray(v)) ok = v.some(function (i) { return __deq(i, x); });
    else if (v && typeof x === 'object') ok = Object.keys(x).every(function (k) { return __deq(v[k], x[k]); });
    else ok = false;
    return this.check(ok, 'include ' + __fmt(x));
  }
  includes(x) { return this.include(x); }
  contain(x) { return this.include(x); }
  contains(x) { return this.include(x); }
  property(name, val) {
    var has = this.v !== null && this.v !== undefined && name in Object(this.v);
    if (arguments.length > 1) return this.check(has && (this.d ? __deq(this.v[name], val) : this.v[name] === val), 'have property ' + __fmt(name) + ' of ' + __fmt(val));
    this.check(has, 'have property ' + __fmt(name));
    if (!this.n) this.v = this.v[name];
    return this;
  }
  get ok() { return this.check(this.v, 'be truthy'); }
  get NaN() { return this.check(typeof this.v === 'number' && isNaN(this.v), 'be NaN'); }
  get exist() { return this.check(this.v !== null && this.v !== undefined, 'exist'); }
  get empty() {
    var v = this.v;
    var ok = typeof v === 'string' || Array.isArray(v) ? v.length === 0 : v && typeof v === 'object' ? Object.keys(v).length === 0 : false;
    return this.check(ok, 'be empty');
  }
  above(n) { return this.check(this.v > n, 'be above ' + n); }
  gt(n) { return this.above(n); }
  greaterThan(n) { return this.above(n); }
  below(n) { return this.check(this.v < n, 'be below ' + n); }
  lt(n) { return this.below(n); }
  lessThan(n) { return this.below(n); }
  least(n) { return this.check(this.v >= n, 'be at least ' + n); }
  gte(n) { return this.least(n); }
  most(n) { return this.check(this.v <= n, 'be at most ' + n); }
  lte(n) { return this.most(n); }
  within(a, b) { return this.check(this.v >= a && this.v <= b, 'be within ' + a + '..' + b); }
  lengthOf(n) { var l = this.v == null ? undefined : this.v.length; return this.check(l === n, 'have length ' + n, ' but got ' + l); }
  length(n) { return this.lengthOf(n); }
  oneOf(list) { var v = this.v; return this.check(list.some(function (i) { return __deq(i, v); }), 'be one of ' + __fmt(list)); }
  match(re) { return this.check(re.test(this.v), 'match ' + re); }
  keys() {
    var want = Array.isArray(arguments[0]) ? arguments[0] : Array.prototype.slice.call(arguments), v = this.v;
    return this.check(v && want.every(function (k) { return k in Object(v); }), 'have keys ' + __fmt(want));
  }
}
// Reserved words, which a class may not name as getters.
[['true', function (v) { return v === true; }], ['false', function (v) { return v === false; }], ['null', function (v) { return v === null; }], ['undefined', function (v) { return v === undefined; }]].forEach(function (w) {
  Object.defineProperty(__Assertion.prototype, w[0], { get: function () { return this.check(w[1](this.v), 'be ' + w[0]); } });
});
['to', 'be', 'been', 'is', 'that', 'which', 'and', 'has', 'have', 'with', 'at', 'of', 'same', 'does', 'still'].forEach(function (w) {
  Object.defineProperty(__Assertion.prototype, w, { get: function () { return this; } });
});

var console = (function () {
  var log = function () {
    __console.push(Array.prototype.map.call(arguments, function (a) { return typeof a === 'string' ? a : __fmt(a); }).join(' '));
  };
  return { log: log, info: log, warn: log, error: log, debug: log };
})();

var pm = {
  environment: Object.assign({ name: __in.environment || undefined }, __scope),
  collectionVariables: __scope,
  globals: __scope,
  variables: __scope,
  info: { eventName: __res ? 'test' : 'prerequest', requestName: __in.name },
  request: {
    get method() { return __req.method; },
    set method(m) { __req.method = String(m).toUpperCase(); },
    get url() {
      var p = __parts();
      return {
        toString: function () { return __req.url; },
        getQueryString: function () { return p.query; },
        getPath: function () { return p.path; },
        getPathWithQuery: function () { return p.path + (p.query ? '?' + p.query : ''); },
        getHost: function () { return p.host; },
        protocol: p.protocol,
        host: p.host ? p.host.split('.') : [],
        path: p.path.split('/').filter(function (s) { return s; }),
        query: __query,
      };
    },
    set url(u) { __req.url = String(u); },
    headers: __headers,
    body: {
      mode: 'raw',
      get raw() { return __req.body; },
      set raw(b) { __req.body = String(b); },
      update: function (b) { __req.body = typeof b === 'string' ? b : JSON.stringify(b); },
      toString: function () { return __req.body; },
    },
  },
  test: function (name, fn) {
    try {
      fn();
      __tests.push({ name: String(name), passed: true, message: '' });
    } catch (e) {
      __tests.push({ name: String(name), passed: false, message: __text(e) });
    }
  },
  expect: function (v) { return new __Assertion(v); },
  // Sends at once and calls back before it returns, so code after it sees the answer.
  sendRequest: function (req, cb) {
    var r = typeof req === 'string' ? { url: req } : req || {};
    var hs = r.header || r.headers || [];
    if (!Array.isArray(hs)) hs = Object.keys(hs).map(function (k) { return { key: k, value: hs[k] }; });
    var b = r.body || {};
    var body = b.mode === 'urlencoded'
      ? (b.urlencoded || []).filter(function (p) { return !p.disabled; }).map(function (p) { return encodeURIComponent(p.key) + '=' + encodeURIComponent(p.value); }).join('&')
      : typeof b === 'string' ? b : b.raw || '';
    var out = JSON.parse(__send(JSON.stringify({
      method: String(r.method || 'GET').toUpperCase(),
      url: __scope.replaceIn(String(r.url)),
      headers: hs.map(function (h) { return { key: String(h.key), value: __scope.replaceIn(String(h.value)), on: !h.disabled }; }),
      body: __scope.replaceIn(body),
    })));
    var err = out.error === undefined ? null : new Error(out.error);
    var res = err ? undefined : __response(out.ok, out.status);
    if (cb) cb(err, res);
    return res;
  },
  cookies: __cookies(__res ? __res.headers : []),
};
pm.test.skip = function () {};

var responseBody = '', responseCode = {}, responseTime = 0, responseHeaders = {};
var __fail = function (msg) { throw new Error(msg); };
// An answer as `pm.response` shows it, for this request's and for pm.sendRequest's.
function __response(res, status) {
  var __hdr = function (n) { var h = res.headers.find(function (h) { return __low(h[0]) === __low(n); }); return h ? h[1] : undefined; };
  var __json = function () {
    try { return JSON.parse(res.body); } catch (e) { throw new Error('The response body is not valid JSON'); }
  };
  var __ok = function () { if (res.code < 200 || res.code > 299) __fail('expected response to be ok but got status ' + res.code); };
  return {
    code: res.code,
    status: status,
    responseTime: res.millis,
    responseSize: res.body.length,
    headers: {
      get: __hdr,
      has: function (n) { return __hdr(n) !== undefined; },
      toObject: function () { var o = {}; res.headers.forEach(function (h) { o[h[0]] = h[1]; }); return o; },
      all: function () { return res.headers.map(function (h) { return { key: h[0], value: h[1] }; }); },
    },
    cookies: __cookies(res.headers),
    text: function () { return res.body; },
    json: __json,
    to: {
      have: {
        status: function (s) {
          var ok = typeof s === 'number' ? res.code === s : status === s;
          if (!ok) __fail('expected response to have status ' + __fmt(s) + ' but got ' + res.code);
        },
        header: function (n, v) {
          var h = __hdr(n);
          if (h === undefined) __fail("expected response to have header '" + n + "'");
          if (arguments.length > 1 && h !== v) __fail("expected header '" + n + "' to be " + __fmt(v) + ' but got ' + __fmt(h));
        },
        jsonBody: function (path, v) {
          var o = __json();
          if (path === undefined) return;
          var at = String(path).split('.').reduce(function (o, k) { return o == null ? undefined : o[k]; }, o);
          if (at === undefined) __fail("expected response to have JSON body at '" + path + "'");
          if (arguments.length > 1 && !__deq(at, v)) __fail("expected JSON body at '" + path + "' to be " + __fmt(v) + ' but got ' + __fmt(at));
        },
      },
      be: {
        get ok() { __ok(); return true; },
        get success() { __ok(); return true; },
        get json() { __json(); return true; },
      },
    },
  };
}
if (__res) {
  pm.response = __response(__res, __in.status);
  responseBody = new String(__res.body);
  responseBody.has = function (s) { return __res.body.indexOf(s) >= 0; };
  responseCode = { code: __res.code, name: __in.status, detail: __in.status };
  responseTime = __res.millis;
  __res.headers.forEach(function (h) { responseHeaders[h[0]] = h[1]; });
}

var postman = {
  setEnvironmentVariable: __scope.set,
  getEnvironmentVariable: __scope.get,
  clearEnvironmentVariable: __scope.unset,
  setGlobalVariable: __scope.set,
  getGlobalVariable: __scope.get,
  clearGlobalVariable: __scope.unset,
  setNextRequest: function () {},
};

function __out() {
  for (var k in tests) __tests.push({ name: k, passed: !!tests[k], message: '' });
  return { variables: __vars, request: __req, tests: __tests, console: __console };
}
