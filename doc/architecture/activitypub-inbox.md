# ActivityPub Follow inbox

## Scope

Shig accepts signed Follow requests for its home instance Actor. Valid requests
are persisted as `pending`. Inbox receipt never automatically sends an `Accept`
or `Reject`. Administrators can explicitly decide through the
[admin API](activitypub-follow-administration.md), which queues a signed response.
Only accepted requests contribute to the public follower collection. Administrators
manage requests and inspect delivery in the web client's Admin → Federation view.

## Routes and processing

- `POST /federation/inbox`
- `POST /federation/accounts/{name}/inbox`

Both routes use `activitypub_federation::actix_web::inbox::receive_activity` with
`WithContext<Follow>`, the `RemoteActor` adapter, and `FederationContext`.
Requests are limited to 100 KiB. Disabled federation or an unknown local actor
returns 404. Missing/invalid body digests and invalid signatures return 401.
Malformed/unsupported activities and an incorrect Follow target return 400.

The library verifies activity/actor URL ownership, loads the signing actor,
checks the body digest and HTTP signature, and then invokes `ActivityHandler`.
Shig's `Follow::verify` requires the object URL to match the home actor exactly.
`Follow::receive` saves the pending request before acknowledging receipt with
HTTP 200 and an empty body. This HTTP acknowledgement is not an ActivityPub Accept.

## Actor records

`FederationContext` shares the existing database pool and local public identity.
The local Actor adapter remains read-only and has no signing private key.
The outgoing worker uses a separate, non-serializable `SigningActor` loaded from
the existing home Actor key; it does not change the public discovery snapshot.

`RemoteActor` implements the library's `Object` and `Actor` traits. It reads cached
public metadata from the existing `actors` table. Missing or stale records are
fetched through the library and upserted into that table. There is no parallel
remote-actor table. Actor imports validate the remote ID and public-key owner;
private keys are never imported, generated, or returned for remote actors.
The upsert also refuses to replace home actors or records with a private key.

Fetching or caching public actor metadata is not federation approval. A fetched
actor may be cached before an incoming request's signature has been checked,
because its key is needed for that check. Only verified requests reach the
pending-request persistence handler. Database work runs in Actix's blocking pool.

## Persistence

Migration `2026-12-24-010000_federation_follow_requests` adds
`federation_follow_requests` with:

- Unique activity ID.
- Follower and target foreign keys referencing the existing Actor table.
- Initial status `pending`.
- UTC creation timestamp.

A retry or concurrent delivery of the same activity ID is idempotent. Reusing an
activity ID for a different actor/target pair is rejected and never overwrites the
existing request. Distinct activity IDs are stored as distinct requests; no
instance-level approval or follower relationship is inferred from them.

Run pending migrations through the normal server startup before receiving
requests. Reverting the migration drops the pending-request table and its data.

Migration `2026-12-27-010000_federation_follow_request_status` adds the decision
statuses `accepted` and `rejected`, optional administrator attribution, and a UTC
decision timestamp. Existing requests stay pending. Decisions and persistent
responses are described in [Admin Follow requests](activitypub-follow-administration.md).

## Tests

The regular API suite checks unsigned requests, unknown/disabled inboxes, payload
limits, local-actor protection, public-key ownership, and discovery compatibility:

```sh
cargo test --offline --package shig_server api::
```

The signed database integration test requires a fresh dedicated PostgreSQL
database. It refuses database names without an `_test` suffix and refuses a
nonempty public schema before running migrations. Do not supply an application
or production database URL.

```sh
createdb -T template0 shig_federation_inbox_test
SHIG_FEDERATION_TEST_DATABASE_URL=postgres://localhost/shig_federation_inbox_test \
  cargo test --offline --package shig_server \
  api::federation::inbox::tests::integration::signed_follows_are_pending_deduplicated_and_never_automatically_accepted \
  -- --ignored --exact
# After inspecting the result, remove only this dedicated test database:
dropdb shig_federation_inbox_test
```

The integration test signs requests with the library and verifies successful
receipt through both inbox routes, duplicate/concurrent delivery, invalid
signatures/digests, wrong targets, unsupported activity types, pending status,
empty accepted followers, and preservation of local private keys. It exercises
actual PostgreSQL migrations and repository operations without sending activities
or connecting to remote instances. The sender is generated only as a test fixture.
