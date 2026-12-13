# API Client for Portix

Send HTTP and GraphQL requests from Portix and read the answers, laid out as in Bruno and Postman.

- **Collections in a tree**: folders and requests, each with its method (GET, POST, DEL, GQL for GraphQL). A click opens a request in a tab; several stay open side by side. A click on a collection opens its page; its caret folds it. The ⋯ beside a line, or a right click, adds a request to a collection or folder, duplicates or copies a request, collection or folder and pastes it into another collection or folder, and renames or deletes a request or collection, in place in the tree. Drag a request or folder onto a collection or folder to move it there.
- **Request and response side by side**: method, address and Send in one row; Params, Body, Headers and Auth on the left (Query and Variables for GraphQL), the answer on the right. Drag the line between them to make either wider. Every edit is kept as you type.
- **Variables**: `{{key}}` in a URL, header, body, query or variables takes its value from the collection's variables, set on the collection's page, which a click on the collection opens.
- **Environments**: sets of variables such as Dev or Prod, apart from the collections, in their own section of the sidebar under Collections. The one picked beside Send goes over the variables of whatever collection is sent, and has a tick in the list; hovering `{{key}}` says which one a value comes from.
- **Auth**: none, Bearer token, Basic auth or API key, per request or inherited from the collection.
- **Answers**: status, time and size; the body (JSON indented, with find and copy) and the headers.
- **Postman**: import a collection exported from Postman (format v2.1 or v2.0), and export one back. Folders, variables, auth, scripts, raw, form-urlencoded and GraphQL bodies come in and go out. Folder scripts and file uploads are left out, and the import says so.
- **Scripts**: Postman pre-request and post-response scripts run on every Send, the collection's first, then the request's. Tests and `console.log` lines show under the response's Tests tab. A pre-request script that fails stops the send. The `pm` API covers:
  - variables: `pm.environment`, `pm.collectionVariables`, `pm.globals` and `pm.variables` (`get`, `set`, `unset`, `has`, `toObject`, `replaceIn`). All of them read the environment in use over the collection's variables, which Portix keeps as one scope. A value set goes to the environment when it has that name or the name is new, else to the collection, and is saved.
  - `pm.request`: `method`, `url`, `headers.add/upsert/remove/get/has`, `body.raw`. Changes apply to what is sent.
  - `pm.response`: `code`, `status`, `responseTime`, `headers.get`, `json()`, `text()`, `to.have.status/header/jsonBody`, `to.be.ok`.
  - `pm.test` and `pm.expect` with the chai words Postman's docs use (`equal`, `eql`, `a`, `include`, `property`, `ok`, `empty`, `above`, `lengthOf`, `oneOf`, `match` and so on), and the older `tests["name"] = …`, `responseBody`, `responseCode` and `postman.setEnvironmentVariable`.
  - Left out: `pm.sendRequest` (it says so when called), the collection runner, `pm.visualizer`, `pm.cookies` and `require`. A script cannot reach the network or disk, and a loop that never ends is stopped.

Collections stay on this computer, readable by you only.

## Build

```sh
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/portix_api_client.wasm extension.wasm
```

Needs Portix 0.1.12 or later.
