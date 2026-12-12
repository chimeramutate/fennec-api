# API Client for Portix

Send HTTP requests from Portix and read the answers, Postman style.

- **Requests in collections**: method, URL, headers (one `Name: value` per line, `#` turns one off) and body. Send keeps your edits.
- **Variables**: `{{key}}` in a URL, header or body takes its value from the collection's variables.
- **Answers**: status, time and size; the body (JSON indented, with find and copy) and the headers.
- **Postman**: import a collection exported from Postman (format v2.1 or v2.0), and export one back. Folders, variables, raw, form-urlencoded and GraphQL bodies come in; Bearer, Basic and API key auth become headers. Scripts, file uploads and other kinds of auth are left out, and the import says so.

Collections stay on this computer, readable by you only.

## Build

```sh
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/portix_api_client.wasm extension.wasm
```

Needs Portix 0.1.12 or later.
