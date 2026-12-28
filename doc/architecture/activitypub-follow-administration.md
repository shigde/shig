# Admin Follow requests

## Scope

The authenticated admin API lists pending incoming Follow requests for the home
instance. It reuses the existing account authentication and administrator role
check. Administrators can accept or reject requests and queue signed responses.
The SDK and the web client's Admin → Federation page expose these operations.
Listing works independently of whether
federation reception is currently enabled, so stored requests remain visible.

## Endpoint

`GET /api/admin/federation/follow-requests?offset=0`

- Account authentication is required: unauthenticated requests return 401.
- Only administrators can list requests; other account roles return 403.
- Offset defaults to zero. Negative, malformed, or overflowing offsets return 400.
- Each page contains at most 50 requests, oldest first; the numeric ID breaks
  ties between equal creation timestamps.
- Only `pending` requests targeting the home instance actor are included.
- Count and page use one read-only, repeatable-read database snapshot.
- The handler runs database work on Actix's blocking pool and makes no network requests.
- Responses use the existing `Body` envelope and `Cache-Control: no-store`.

Example response:

```json
{
  "message": "ok",
  "data": {
    "requests": [
      {
        "id": 1,
        "activity_id": "https://remote.example/follow/1",
        "follower": {
          "id": "https://remote.example/accounts/remote",
          "preferred_username": "remote",
          "actor_type": "Application",
          "domain": "remote.example"
        },
        "target_actor_id": "https://example.org/federation/accounts/shig",
        "status": "pending",
        "created_at": "2026-12-27T12:00:00Z",
        "decided_at": null,
        "decided_by_user_id": null,
        "delivery": null
      }
    ],
    "total": 1,
    "offset": 0,
    "limit": 50
  }
}
```

The follower identity is read from existing Actor records. Domain is the host of
the Actor ID, not a self-reported display name. Actor keys and private metadata
are neither queried nor returned. Stored actor types are explicitly converted
to the protocol model at the database boundary. An offset past the last entry
returns an empty request list while preserving the filtered total.

## Status models and migration

`models/federation/inbox/follow` defines the request, actor summary, page, and
`FollowRequestStatus` (`pending`, `accepted`, `rejected`). Database operations
live under `db/federation/inbox/follow`, with insertion in `insert.rs` and
listing in `read.rs`. Response models and their worker live under
`models/federation/outbox/follow`; persistent delivery operations live under
`db/federation/outbox/follow`. ActivityPub protocol models remain under
`models/federation/activities`.

Migration `2026-12-27-010000_federation_follow_request_status` expands the
status constraint, adds `decided_at` and `decided_by_user_id`, and indexes the
pending queue. It preserves all existing pending requests. Pending requests
must have neither a decision timestamp nor a deciding administrator. Accepted
and rejected records require a decision timestamp. The administrator foreign
key is cleared if that user is deleted; the decision and timestamp remain.

The down migration succeeds only while all requests are pending. It refuses to
discard recorded decisions. Incoming duplicate activity IDs never reset status
because insertion still uses `ON CONFLICT DO NOTHING`.

## Decision and detail endpoints

- `GET /api/admin/federation/follow-requests/{id}` returns one request, including
  any decision and current delivery status.
- `POST /api/admin/federation/follow-requests/{id}/accept` accepts it.
- `POST /api/admin/federation/follow-requests/{id}/reject` rejects it.

Both POST routes have no request body. They require an authenticated administrator
and enabled federation. The database rechecks that the administrator is active
and still has the Admin role while holding a shared user-row lock. A request-row
lock serializes concurrent decisions. Repeating the same decision returns the
same response; the opposite decision returns 409. Unknown IDs return 404,
nonpositive IDs return 400, and disabled federation returns 503 for decisions.

HTTP 200 confirms the local decision, not remote receipt. Responses use the same
request model as the detail route, with the original administrator attribution
and decision time. A detail response's `delivery` contains the response activity
ID, status, attempts, last HTTP status, next retry time, and completion time.
No payload, inbox, signing key, or remote response body is exposed there.

## Signed responses and durable delivery

Migration `2026-12-27-020000_federation_follow_responses` adds a durable response
table. The decision and its serialized response are saved in one transaction.
The response embeds the original Follow's ID, actor, target, and `Follow` type,
and addresses only the requesting actor. It has a stable local activity ID;
retries reuse that ID and body. Approving a request does not follow the remote
actor back or create a MoQ connection.

`SigningActor` loads and validates the existing home actor's private/public key
pair only in the backend. It has no serializer and its Debug representation omits
the private key. The public `LocalActor` retains no private key. Actor documents
advertise `manuallyApprovesFollowers: true`.

The worker uses `activitypub_federation::activity_sending::SendActivityTask`
to prepare, sign, and send each response. The library's in-memory queue is not
used for durable acknowledgements. Production URL validation stays enabled,
redirects are disabled, HTTP requests have a 10-second timeout, and the complete
signing/preparation/send attempt is bounded to 60 seconds. Invalid or
filtered inboxes are never treated as successfully delivered.

Delivery states are `pending`, `sending`, `delivered`, and `failed`. A small
HTTP middleware observes status codes because the library reports terminal 4xx
as handled. Only a successful 2xx is recorded as delivered. Other 4xx are failed,
except 408 and 429, which are retried. Network errors, 5xx, and other retryable
failures leave the administrator's decision unchanged and schedule another
attempt after 1 minute, 5 minutes, 30 minutes, then at most hourly.

One worker per server polls every 5 seconds while federation is enabled. Claims
use `SKIP LOCKED`, a 2-minute lease, and a fresh claim token. Expired claims are
recovered after a restart; an old worker cannot overwrite a newer claim's result.
A crash after remote receipt but before the delivery update can cause a replay:
delivery is at least once, with the same activity ID for remote deduplication.
The response migration refuses rollback while responses exist.

Accepted followers are listed once per Actor in the public follower collection,
with 50 entries per page and `?offset=N`/`next` pagination. Pending and rejected
requests are excluded. This does not publish private response activities in the
public outbox; following remains independent. Incoming Undo and other activities
remain unsupported in this step.

## Verification

Regular tests cover anonymous access on the registered route, role checks,
invalid offsets, model/status conversion, UTC timestamps, and restricted actor
summary fields. The existing ignored signed-inbox PostgreSQL test is extended
to cover actual listing, empty results, pending-only filtering, pagination,
stable ordering, decision constraints, migration rollback, and unchanged requests.

Signature tests exercise the real library sender and receiver with an in-memory
HTTP transport, including invalid paths, altered bodies, and retryable versus
terminal status codes. The database test additionally covers admin decisions,
role changes, competing decisions, idempotency, accepted follower membership,
retry/restart behavior, stable response IDs, and expired-lease fencing.

That test still requires a new, empty database whose name ends in `_test`;
see [Follow inbox](activitypub-inbox.md#tests) for the invocation. It does not
call any production database or contact remote servers; its HTTP transport is mocked.
