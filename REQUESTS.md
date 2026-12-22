# Requests and their kinds

The API Client sends nine kinds of request. Each one opens in a tab with its kind's icon, and has the same layout: a tag, the address and the main button in one row at the top, tabs for what goes with it on the left, and what comes back on the right.

| Kind | Tag | Address | Button | What comes back |
|---|---|---|---|---|
| [HTTP](#http) | the method (GET, POST…) | `https://api.example.com/users` | Send | one response |
| [GraphQL](#graphql) | GQL | `https://api.example.com/graphql` | Send | one response |
| [gRPC](#grpc) | gRPC | `grpc://localhost:50051` | Send | one response, or a stream of them |
| [WebSocket](#websocket) | WS | `wss://echo.example.com` | Connect | messages, as they come |
| [Event stream](#event-stream-sse) | SSE | `https://api.example.com/events` | Connect | events, as they come |
| [Socket.IO](#socketio) | SIO | `http://localhost:3000` | Connect | events, as they come |
| [MQTT](#mqtt) | MQTT | `mqtt://localhost:1883` | Connect | messages on the topics subscribed to |
| [RabbitMQ](#rabbitmq-amqp) | AMQP | `amqp://localhost:5672` | Connect | messages from the queues consumed |
| [Kafka](#kafka) | KAFKA | `kafka://localhost:9092` | Connect | records from the topics consumed |

## Making one

- **From the start page**: with no request open, the chips under *Or start one by kind* open a new request of that kind.
- **From the sidebar**: **+** > Request, then pick the kind; or the ⋯ beside a collection or folder > Add request.
- **New tab**: Cmd+T (Ctrl+T) opens a new HTTP request.

A new request is a draft until it is saved: the dot on its tab says there is something to save, and **Save** (the disk beside the main button) puts it in a collection. Every edit is kept as you type, drafts included.

`{{variables}}` work in every kind: in the address, headers, auth, body and messages. They come from the collection and the environment picked beside the tabs.

## Times

Every time is shown in the unit that suits it: **ns** (nanoseconds), **µs** (microseconds), **ms** (milliseconds), then seconds and minutes, as `850 ns`, `420 µs`, `7 ms`, `1.23 s` or `1 m 05 s`. While something is going, the time so far counts up in the top right corner.

## Requests that answer once

### HTTP

The tag is a dropdown with the method, each in its own colour: GET, POST, PUT, PATCH, DELETE, HEAD and OPTIONS.

| Tab | Holds |
|---|---|
| Params | query parameters, kept in step with the address |
| Body | none, form-data, x-www-form-urlencoded, raw (Text, JavaScript, JSON, HTML, XML) or binary |
| Headers | the request's headers |
| Auth | none, Bearer, Basic, API key, Digest, AWS Signature v4, OAuth 2.0, or inherit from the collection |
| Scripts | pre-request and post-response scripts, see [SCRIPTS.md](SCRIPTS.md) |
| Settings | timeout, follow redirects, verify SSL certificates, proxy |

The response shows its status, time and size, then Body, Headers, Cookies and Tests. **Save as example** keeps it with the request; **Save response…** writes the body to a file. The `< >` button opens the request as code in twelve languages. Pasting a `curl …` command into the address fills in the whole request.

### GraphQL

Sent as an HTTP POST with the query and variables as JSON.

| Tab | Holds |
|---|---|
| Query | the query, mutation or subscription |
| Variables | the variables, as JSON |
| Schema | the server's schema, asked for by introspection: a click on a field writes a query for it |
| Headers, Auth, Scripts, Settings | as for HTTP |

### gRPC

The method is picked in the dropdown beside the tag. Its list comes from one of two places, both at the bottom of the dropdown:

- **Import .proto file**: reads the services and methods from a file. It may import Google's well-known types (`google/protobuf/...`); paste anything else it imports into it. The file shows in the **Definition** tab, where it can be edited.
- **Use server reflection**: asks the server at the address for its services and methods, with the request's metadata and auth. The server must have reflection on.

Until either has run, the dropdown says how to get the methods. With methods loaded it has a search box.

| Tab | Holds |
|---|---|
| Message | the message as JSON; **Example message** fills in the method's fields. For a method that takes a stream, a JSON array sends each item in turn |
| Headers | the call's metadata |
| Auth | as for HTTP |
| Definition | the .proto in use, or a note that the methods come from reflection |
| Settings | the call's deadline in milliseconds, and whether certificates are checked |

`grpc://` and a bare `host:port` go in the clear; `grpcs://` goes over TLS. The response shows the gRPC status (`0 OK`, or the code and its name), the time and size, the message as JSON, and the headers and trailers. A method that answers with a stream shows its messages as a JSON array.

## Connections that stay open

These have **Connect** in place of Send. While connected, what comes in shows on the right, newest first, each line with its time since connecting; **Clear** empties the list. **Disconnect**, or closing the tab, ends it. While connecting, the button reads **Cancel**. Up to 8 connections stay open at once.

A message that reads as JSON gets **Beautify**, and a `{` or `[` typed in it is closed for you, as in an HTTP JSON body.

### WebSocket

| Tab | Holds |
|---|---|
| Message | text to send; **Send message** sends it |
| Params, Headers, Auth | sent with the handshake |

### Event stream (SSE)

Server-sent events over HTTP: the server talks, the request listens.

| Tab | Holds |
|---|---|
| Params, Headers, Auth | sent with the request that opens the stream |

### Socket.IO

For a Socket.IO server (protocol v4). Type the server's address, as `http://localhost:3000`; a path such as `/chat` is the namespace. A server on another path than `/socket.io/` is reached by typing that path.

| Tab | Holds |
|---|---|
| Message | the event's name and its data, as JSON or text; **Emit** sends it |
| Params, Headers, Auth | sent with the handshake |

The server's events show on the right as they come.

## Message brokers

MQTT, RabbitMQ and Kafka log in with a user name and password: pick **Basic auth** in the Auth tab. With no auth, MQTT and Kafka connect without a login and RabbitMQ as `guest`.

### MQTT

`mqtt://` (port 1883) in the clear, `mqtts://` (port 8883) over TLS.

| Tab | Holds |
|---|---|
| Message | **Subscribe to**: topics, one a line (`sensors/#`), subscribed on connecting or at once with **Subscribe**. Then a topic and a message to publish, its **QoS** (0, 1 or 2) and whether it is **Retained**; **Publish** sends it |
| Last Will | a topic, message, QoS and retain flag the broker publishes for this client if it drops without a Disconnect. No topic, no will |
| Auth | none or Basic auth |
| Settings | **Client ID** (empty: a new random one each time), **Keep alive** in seconds (empty is 30, 0 sends no pings), and **Clean session**: off keeps the subscriptions and missed QoS 1 and 2 messages for the next connection, which needs a client ID |

### RabbitMQ (AMQP)

`amqp://` (port 5672) in the clear, `amqps://` (port 5671) over TLS. A path is the virtual host: `amqp://host/prod`; none is `/`.

| Tab | Holds |
|---|---|
| Message | **Consume from**: queues, one a line, consumed on connecting or at once with **Consume**. Then an **Exchange** (empty: the default one), a **Routing key** (with the default exchange, a queue's name) and the message; **Publish** sends it |
| Auth | none or Basic auth |

### Kafka

`kafka://` or `host:port` (port 9092) in the clear; `kafkas://`, `ssl://` or `tls://` (port 9093) over TLS. Basic auth logs in by SASL PLAIN.

| Tab | Holds |
|---|---|
| Message | **Consume from**: topics, one a line, **From now on** or **From the start**, consumed on connecting or at once with **Consume**. Then a **Topic**, a **Key** (empty for none), a **Partition** (empty to let Kafka pick one), the **Value**, and whether to **Wait for acks**; **Produce** sends it |
| Headers | sent as each produced record's headers |
| Auth | none or Basic auth |

Each record that comes in shows as `topic/partition #offset`, with its key and headers, then its value. A produced record shows the offset the broker gave it.
