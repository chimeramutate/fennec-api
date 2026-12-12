# API Client for Portix

Send HTTP and GraphQL requests from Portix and read the answers, laid out as in Bruno and Postman.

- **Collections in a tree**: folders and requests, each with its method (GET, POST, DEL, GQL for GraphQL). A click opens a request in a tab; several stay open side by side. A click on a collection opens its page; its caret folds it. The ⋯ beside a line, or a right click, adds a request to a collection or folder, duplicates or copies a request, collection or folder and pastes it into another collection or folder, and renames or deletes a request or collection, in place in the tree. Drag a request or folder onto a collection or folder to move it there.
- **Request and response side by side**: method, address and Send in one row; Params, Body, Headers and Auth on the left (Query and Variables for GraphQL), the answer on the right. Drag the line between them to make either wider. Every edit is kept as you type.
- **Variables**: `{{key}}` in a URL, header, body, query or variables takes its value from the collection's variables, set on the collection's page, which a click on the collection opens.
- **Auth**: none, Bearer token, Basic auth or API key, per request or inherited from the collection.
- **Answers**: status, time and size; the body (JSON indented, with find and copy) and the headers.
- **Postman**: import a collection exported from Postman (format v2.1 or v2.0), and export one back. Folders, variables, auth, raw, form-urlencoded and GraphQL bodies come in and go out. Scripts and file uploads are left out, and the import says so.

Collections stay on this computer, readable by you only.

## Build

```sh
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/portix_api_client.wasm extension.wasm
```

Needs Portix 0.1.12 or later.
