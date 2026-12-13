# API Client for Portix

Send HTTP and GraphQL requests from Portix and read the answers, laid out as in Bruno and Postman.

- **Collections in a tree**: folders and requests, each with its method (GET, POST, DEL, GQL for GraphQL). A click opens a request in a tab; several stay open side by side. A click on a collection opens its page, and a click on a folder opens its scripts; a caret folds it. The ⋯ beside a line, or a right click, adds a request to a collection or folder, duplicates or copies a request, collection or folder and pastes it into another collection or folder, and renames or deletes a request or collection, in place in the tree. Drag a request or folder onto a collection or folder to move it there. The filter field at the top, beside + and import, narrows the tree to requests whose name or URL has the text, folders and collections whose name has it, and environments by name; Escape or × clears it. Cmd+F with the pointer over the sidebar puts the cursor in the filter; over the response, it opens the body's find bar.
- **Request and response side by side**: method, address and Send in one row; Params, Body, Headers and Auth on the left (Query and Variables for GraphQL), the answer on the right. Drag the line between them to make either wider. Every edit is kept as you type.
- **Variables**: `{{key}}` in a URL, header, body, query or variables takes its value from the collection's variables, set on the collection's page, which a click on the collection opens.
- **Environments**: sets of variables such as Dev or Prod, apart from the collections, in their own section of the sidebar under Collections. The one picked at the right of the open tabs goes over the variables of whatever collection is sent, and has a tick in the list; hovering `{{key}}` says which one a value comes from.
- **Auth**: none, Bearer token, Basic auth or API key, per request or inherited from the collection.
- **Answers**: status, time and size; the body (JSON indented, with find and copy) and the headers.
- **Postman**: import a collection exported from Postman (format v2.1 or v2.0), and export one back. Folders, variables, auth, scripts (of the collection, its folders and its requests), saved examples, raw, form-urlencoded and GraphQL bodies come in and go out. File uploads are left out, and the import says so. The same Import button takes a Postman environment file and adds it to Environments. A collection that comes with scripts asks first whether to keep them, as they run on every Send with the environment's variables at hand. Share, in a collection's ⋯ menu, exports it for another client: Postman v2.1 (which Insomnia, Bruno, Hoppscotch, Thunder Client and Apidog import as well), Insomnia's export v4, Bruno's collection JSON, or an OpenAPI 3.0 description built from the paths, parameters, bodies and saved examples. Scripts go only to Postman, and OpenAPI names an auth's kind without its values. The dialog shows the file's name and size and what the collection holds; it and the collection's page say when the file would carry tokens, passwords or variable values.
- **History**: every request sent is kept in History, under Environments, newest first and grouped by how long ago it went (last hour, 24 hours, 7 days, older), its path before its host, up to the last 100, with variables filled in as sent. A click opens one in a new tab to change and send again; a right click deletes one or clears the list.
- **Paste a cURL command**: pasting `curl …` into the address field fills in the method, address, headers, body and Basic auth. What it cannot take, such as files sent with `-F`, is named in the notice.
- **Cookies**: cookies an answer sets are kept and sent with later requests to the same site, as in a browser. The answer's Cookies tab lists those kept for its site, and drops one or all of them.
- **Code snippet**: dragging the grip at a request page's right edge to the left opens a panel with the request as code to copy; its edge sizes it, and dragging it back to the right or its × shuts it, in cURL, raw HTTP, JavaScript fetch, Node.js Axios, Python Requests, Go, Java OkHttp, C# HttpClient, PHP cURL, Ruby Net::HTTP, Swift URLSession or Rust reqwest. Variables are filled in from the collection and the environment in use, so the code carries tokens as they are. The language chosen is remembered.
- **Examples**: Save as example, beside the status of a response, keeps that response with its request, as in Postman. Examples sit under the request in the tree; a click opens one with the request's URL, params, headers and body, and the response's status code, headers and body. All but the response body can be edited there, and the ⋯ renames or deletes one.
- **Scripts**: Postman pre-request and post-response scripts run on every Send, the collection's first, then the request's. Tests show under the response's Tests tab, and `console.log` lines and script errors in the Console. A pre-request script that fails stops the send. [SCRIPTS.md](SCRIPTS.md) explains how to write them, with examples. The `pm` API covers:
  - variables: `pm.environment`, `pm.collectionVariables`, `pm.globals` and `pm.variables` (`get`, `set`, `unset`, `has`, `toObject`, `replaceIn`). All of them read the environment in use over the collection's variables, which Portix keeps as one scope. A value set goes to the environment when it has that name or the name is new, else to the collection, and is saved.
  - `pm.request`: `method`, `url` (with `getQueryString`, `getPath`, `getHost` and `query` to read and change parameters), `headers.add/upsert/remove/get/has`, `body.raw` and `body.update`. Changes apply to what is sent.
  - `pm.response`: `code`, `status`, `responseTime`, `headers.get`, `json()`, `text()`, `to.have.status/header/jsonBody`, `to.be.ok`.
  - `pm.test` and `pm.expect` with the chai words Postman's docs use (`equal`, `eql`, `a`, `include`, `property`, `ok`, `empty`, `above`, `lengthOf`, `oneOf`, `match` and so on), and the older `tests["name"] = …`, `responseBody`, `responseCode` and `postman.setEnvironmentVariable`.
  - `pm.sendRequest` (through Portix, with its own console line), `pm.cookies` from the answer, `pm.info.requestName` and `pm.environment.name`.
  - `CryptoJS` hashes and HMACs (MD5, SHA1, SHA224, SHA256, SHA384, SHA512) with the Hex, Base64, Utf8 and Latin1 encodings, `btoa` and `atob`, and `require` for `crypto-js`, `uuid`, `atob` and `btoa`.
  - Dynamic variables `{{$guid}}`, `{{$randomUUID}}`, `{{$timestamp}}`, `{{$isoTimestamp}}` and `{{$randomInt}}`, in scripts and in the request. Each has one value for a whole send, so a script can sign what is sent.
  - Left out: the collection runner, `pm.visualizer`, AES, lodash's `_` and `require` of other modules. A script cannot reach the disk, and a loop that never ends is stopped.

Collections stay on this computer, readable by you only.

## Build

```sh
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/portix_api_client.wasm extension.wasm
```

Needs Portix 0.1.12 or later.
