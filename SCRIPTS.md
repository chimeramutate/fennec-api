# Writing scripts

Scripts are JavaScript that runs around a request: a **pre-request** script before it is sent, and a **post-response** script after the answer comes back. They use Postman's `pm` API, so most Postman scripts work as they are.

## Where scripts go

- **A request's scripts**: open the request, go to the **Scripts** tab, and pick **Pre-request** or **Post-response**.
- **A collection's scripts**: click the collection in the sidebar, then its **Scripts** tab. They run for every request in the collection.
- **A folder's scripts**: click the folder in the sidebar. They run for every request in that folder and the folders inside it.

On each Send the order is:

1. The collection's pre-request script, then each folder's from the outermost in, then the request's.
2. The request is sent, with `{{variables}}` filled in *after* the pre-request scripts, so values they set are used.
3. The post-response scripts, in the same order: collection, folders, request. These run for any answer, including 4xx and 5xx; they do not run when there is no answer (no connection, Cancel, timeout).

If a pre-request script throws, the request is not sent and the error shows in the **Console**. If a post-response script throws, the answer still shows and the error goes to the Console.

Each script runs in its own block, so two scripts can both declare `const body` without clashing.

## Console

`console.log`, `console.info`, `console.warn` and `console.error` write to the **Console** at the bottom of the page. The Console button appears once there is something in it. Every request also gets a line there, showing the request and response headers and bodies exactly as they went out and came back.

```js
console.log("token is", pm.environment.get("token"));
console.log(pm.request.body.raw);
```

## Variables

Variables are the `{{name}}` values in the URL, headers, auth, body and GraphQL query. They come from two places:

- the **collection's variables**, on the collection's **Variables** tab;
- the **environment** picked beside Send (such as Dev or Prod), from the **Environments** section of the sidebar. Its values win over the collection's when both have the same name.

`pm.environment`, `pm.collectionVariables`, `pm.globals` and `pm.variables` all read and write the same set: the environment in use over the collection's variables.

| Call | Does |
|---|---|
| `get("name")` | The value, or `undefined` |
| `set("name", value)` | Sets it; numbers and booleans are stored as text |
| `has("name")` | `true` if it is set and on |
| `unset("name")` | Removes it |
| `toObject()` | All of them as `{ name: value }` |
| `replaceIn("Bearer {{token}}")` | The text with `{{name}}` filled in |

A value set from a script is saved. It goes to the environment in use when that environment already has the name, or when the name is new; otherwise it updates the collection's variable of that name. With no environment picked, it goes to the collection.

## Changing the request (pre-request)

### Body

Use a variable in the body, and set it from the script:

```js
pm.environment.set("userId", 42);
pm.environment.set("now", new Date().toISOString());
```

```json
{
  "id": {{userId}},
  "createdAt": "{{now}}"
}
```

Put quotes around text values (`"{{now}}"`) and leave them off numbers and booleans (`{{userId}}`).

Or change the body itself. `pm.request.body.raw` is the body as text; `update` takes text or an object, which becomes JSON:

```js
const body = JSON.parse(pm.request.body.raw || "{}");
body.requestId = Date.now().toString();
body.tags = ["portix", "test"];
pm.request.body.update(body);
```

```js
pm.request.body.update({ name: "Ann", active: true });
```

If the body type was **none**, a body set from a script is still sent: as JSON when it parses as JSON, as text otherwise, with a matching `Content-Type`.

### Headers

```js
pm.request.headers.upsert({ key: "Authorization", value: "Bearer " + pm.environment.get("token") });
pm.request.headers.add({ key: "X-Request-Id", value: Date.now().toString() });
pm.request.headers.remove("X-Debug");
pm.request.headers.get("Accept");   // the value, or undefined
pm.request.headers.has("Accept");   // true or false
```

`upsert` replaces a header of the same name (any case) or adds it; `add` always adds one.

### Method and URL

```js
pm.request.method = "POST";
pm.request.url = pm.variables.replaceIn("{{base}}/v2/users");
console.log(pm.request.url.toString());
```

The URL can also be read in parts. The query is given as written, `{{variables}}` and all; pass it through `pm.variables.replaceIn` for the values.

```js
const url = pm.request.url;
url.getHost();          // "api.example.com" (or "{{base}}" when the URL starts with a variable)
url.getPath();          // "/v1/users"
url.getQueryString();   // "page=1&sort=name"
url.getPathWithQuery(); // "/v1/users?page=1&sort=name"
url.protocol;           // "https"

url.query.get("page");                       // "1"
url.query.has("sort");                       // true
url.query.toObject();                        // { page: "1", sort: "name" }
url.query.upsert({ key: "page", value: 2 }); // changes the URL that is sent
url.query.add({ key: "ts", value: "{{$timestamp}}" });
url.query.remove("sort");
```

## Dynamic variables

These give a new value on every send, with no setup. They work in the URL, headers, body and auth, and in `pm.variables.replaceIn`.

| Variable | Gives |
|---|---|
| `{{$guid}}`, `{{$randomUUID}}` | A UUID v4, such as `451a7646-6760-48e4-be01-2183f27b47a3` |
| `{{$timestamp}}` | The Unix time in seconds |
| `{{$isoTimestamp}}` | The time in ISO 8601, UTC, such as `2026-12-13T08:05:09.123Z` |
| `{{$randomInt}}` | A whole number from 0 to 1000 |

Each has **one value for the whole send**: a script that reads `{{$timestamp}}` with `replaceIn` gets the same value that goes out in the request. (Postman gives a new value each time, which breaks signatures.)

## Hashes, signatures and encoding

`CryptoJS` is there as in Postman, for hashes, HMACs and encodings:

```js
CryptoJS.SHA256("text").toString();                    // hex
CryptoJS.HmacSHA256("message", "secret").toString();   // hex
CryptoJS.HmacSHA256("message", "secret").toString(CryptoJS.enc.Base64);
CryptoJS.enc.Base64.stringify(CryptoJS.enc.Utf8.parse("hello"));  // "aGVsbG8="
CryptoJS.enc.Utf8.stringify(CryptoJS.enc.Base64.parse("aGVsbG8=")); // "hello"
```

- Hashes: `MD5`, `SHA1`, `SHA224`, `SHA256`, `SHA384`, `SHA512`, each also as `Hmac…` (such as `HmacSHA512(message, key)`).
- Encodings: `CryptoJS.enc.Hex`, `Base64`, `Utf8` and `Latin1`, each with `parse` and `stringify`. A text argument is read as UTF-8.
- `btoa` and `atob` for Base64 of plain (Latin1) text.
- `require("crypto-js")`, `require("uuid").v4()`, `require("atob")` and `require("btoa")` work, for scripts written that way. Other modules are not there.
- AES and the other ciphers are not there.

### Signing a request with HMAC

A Postman signing script runs as it is:

```js
const secretKey = pm.variables.get("secretKey") || "";

let rawPayload = "";
if (pm.request.method === "GET") {
  rawPayload = pm.request.url.getQueryString() || "";
} else {
  rawPayload = (pm.request.body && pm.request.body.mode) ? pm.request.body.toString() : "";
}

const stringToSign = pm.variables.replaceIn(rawPayload);
const signature = CryptoJS.HmacSHA256(stringToSign, secretKey).toString();

console.log("String to Sign:", stringToSign);
console.log("Generated Signature:", signature);

pm.request.headers.upsert({ key: "Signature", value: signature });
```

Keep `secretKey` in an environment or the collection's variables rather than in the script. The Console's line for the request shows the `Signature` header that went out.

## Sending another request from a script

`pm.sendRequest` sends a request of its own, through Portix like a Send (the extension's network permission applies), and gets a line in the Console. It calls back **before it returns**, so code after it already sees what the callback set.

```js
pm.sendRequest({
  url: "{{base}}/auth/token",
  method: "POST",
  header: { "Content-Type": "application/json" },
  body: { mode: "raw", raw: JSON.stringify({ user: "ann", key: pm.environment.get("apiKey") }) },
}, (err, res) => {
  if (err) {
    console.error("token request failed:", err.message);
    return;
  }
  pm.environment.set("token", res.json().access_token);
});

pm.request.headers.upsert({ key: "Authorization", value: "Bearer " + pm.environment.get("token") });
```

- The first argument is a URL or `{ url, method, header, body }`. `header` is an object or a list of `{ key, value }`; `body` is `{ mode: "raw", raw }` or `{ mode: "urlencoded", urlencoded: [{ key, value }] }`.
- `{{variables}}` in the URL, headers and body are filled in.
- `err` is `null` when there is an answer, even a 4xx or 5xx; `res` has the same reads as `pm.response` (`code`, `status`, `json()`, `text()`, `headers`, `cookies`).

## Reading the response (post-response)

| Call | Gives |
|---|---|
| `pm.response.code` | The status code, such as `200` |
| `pm.response.status` | Its reason, such as `"OK"` |
| `pm.response.responseTime` | Milliseconds |
| `pm.response.responseSize` | Body length in characters |
| `pm.response.json()` | The body parsed as JSON; throws if it is not JSON |
| `pm.response.text()` | The body as text |
| `pm.response.headers.get("Content-Type")` | A header, any case, or `undefined` |
| `pm.response.headers.has("Set-Cookie")` | `true` or `false` |
| `pm.response.headers.toObject()` | All headers as `{ name: value }` |
| `pm.response.cookies.get("sid")`, `pm.cookies.get("sid")` | A cookie the answer set, by name |

`pm.info.requestName` is the request's name, `pm.info.eventName` is `"prerequest"` or `"test"`, and `pm.environment.name` is the environment in use (or `undefined`).

### Keep a value for the next request

The most common use: log in, keep the token, use it everywhere else.

```js
// Post-response script of the login request
const data = pm.response.json();
pm.environment.set("token", data.access_token);
```

Then in other requests, use `{{token}}` in a header, or set the collection's **Authorization** to Bearer token with `{{token}}`, so every request inherits it.

## Tests

`pm.test` records a named check; the **Tests** tab of the response shows each one as passed or failed, with the reason. It appears only when a script made tests.

```js
pm.test("status is 200", () => {
  pm.response.to.have.status(200);
});

pm.test("returns a list of users", () => {
  const data = pm.response.json();
  pm.expect(data.users).to.be.an("array");
  pm.expect(data.users).to.have.lengthOf(3);
  pm.expect(data.users[0]).to.have.property("name");
});

pm.test("is fast", () => {
  pm.expect(pm.response.responseTime).to.be.below(500);
});
```

A failed check inside one `pm.test` does not stop the others.

### Response checks

```js
pm.response.to.have.status(201);          // or a reason: .status("Created")
pm.response.to.have.header("Content-Type");
pm.response.to.have.header("Content-Type", "application/json");
pm.response.to.have.jsonBody("user.id");  // a path exists
pm.response.to.have.jsonBody("user.id", 7);
pm.response.to.be.ok;                     // any 2xx
pm.response.to.be.json;
```

### `pm.expect`

Chain words (`to`, `be`, `been`, `is`, `that`, `which`, `and`, `has`, `have`, `with`, `at`, `of`, `same`, `does`, `still`) only read well; `not` turns a check around and `deep` compares objects by content.

| Check | Example |
|---|---|
| `equal` / `eq` | `pm.expect(code).to.equal(200)` |
| `eql`, `deep.equal` | `pm.expect(obj).to.eql({ a: 1 })` |
| `a` / `an` | `pm.expect(x).to.be.a("string")`; also `"array"`, `"object"`, `"number"`, `"null"` |
| `include` / `contain` | strings, arrays, and part of an object |
| `property` | `to.have.property("id")`, `to.have.property("id", 7)`; without a value it moves on to the property |
| `keys` | `to.have.keys("id", "name")` |
| `lengthOf` | `to.have.lengthOf(3)` |
| `above` / `gt`, `below` / `lt`, `least` / `gte`, `most` / `lte`, `within(a, b)` | numbers |
| `oneOf` | `to.be.oneOf([200, 201])` |
| `match` | `to.match(/^ey/)` |
| `ok`, `true`, `false`, `null`, `undefined`, `exist`, `empty`, `NaN` | `to.be.empty`, `to.not.be.null` |

### Older Postman style

These still work, for scripts copied from old collections:

```js
tests["status is 200"] = responseCode.code === 200;
tests["has a token"] = responseBody.has("token");
postman.setEnvironmentVariable("token", JSON.parse(responseBody).token);
```

`responseBody`, `responseCode` (`code`, `name`), `responseTime` and `responseHeaders` are there too.

## Examples

### Sign a request

```js
const ts = Math.floor(Date.now() / 1000).toString();
pm.request.headers.upsert({ key: "X-Timestamp", value: ts });
pm.request.headers.upsert({ key: "X-Signature", value: ts + ":" + pm.environment.get("clientId") });
```

### Number each request

```js
const n = Number(pm.collectionVariables.get("counter") || 0) + 1;
pm.collectionVariables.set("counter", n);
```

### Check an error answer

```js
pm.test("missing user gives 404 with a message", () => {
  pm.response.to.have.status(404);
  pm.expect(pm.response.json()).to.have.property("error");
});
```

## What is not there

- `pm.visualizer` and `postman.setNextRequest`: the Runner sends a collection's requests in the tree's order, and a script does not change it.
- AES and other ciphers, lodash's `_`, and `require` of modules other than `crypto-js`, `uuid`, `atob` and `btoa`.
- A cookie jar: `pm.cookies` reads only what the answer set, and cookies are not sent back on their own.
- A script cannot reach the disk, and reaches the network only through `pm.sendRequest`. A loop that runs too long, or recursion that goes too deep, is stopped with an error in the Console.
