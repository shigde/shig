# Distributed live-streaming for the Fediverse

- Shig enables distributed live streams via the Ferdivers. 
- Shig scales primarily through your server community, not through the viewers. 
- Shig distributes the streaming costs across the different server providers.

## Get Started

For a local development setup:

```sh
brew install postgresql gstreamer
cargo install diesel_cli --no-default-features --features postgres
createdb shig
echo DATABASE_URL=postgres://postgres@localhost:5432/shig > .env
diesel migration run
cargo run -- --config config/dev.toml
```

H.264/Opus livestream publishing uses the in-process MediaBridge crate. Other supported video codecs retain the GStreamer path (>= 1.24). See [Relay Architecture](doc/architecture/relay.md) for the paths and required Linux packages.

## Install

For production setup, start with [Shig Server](doc/admin/shig-server.md) and [Production](doc/admin/production.md).

## Configuration

The server configuration is documented in [Config](doc/config.md).

## Documentation

Please follow this link: [Doc](doc/index.md).

