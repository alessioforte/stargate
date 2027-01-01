# Admin collection searches

`GET /admin/users`, `/admin/organizations`, `/admin/service-accounts`,
`/admin/oauth/clients` and `/admin/api-keys` use cursor pagination:

```http
GET /admin/users?q=alice&limit=20
Authorization: Bearer <admin-credential>
```

The response contains `data`, `limit`, and `nextCursor`. Pass a non-null
`nextCursor` unchanged as `cursor` on the next request, keeping the same search
and filters. A null cursor ends the listing. The default limit is 20 and the
maximum is 100. Malformed cursors and unknown query parameters, including
`offset`, return `400 request.invalid`. NUL characters in search text or cursor
IDs are rejected before the collection query reaches the database.

Rows follow descending creation time, then descending ID (`clientId` for
OAuth clients). The cursor is an exclusive position, so deleting its row does
not invalidate it and new rows above it do not shift subsequent pages.
Listings are live views rather than snapshots: changing a row's searchable
fields can add or remove it from later pages. The Console keeps cursors for
visited pages to provide Previous and Next navigation. There is no total count
or arbitrary page-number jump on these collections.

Search matches a literal substring in email, given name, family name or
nickname for users; name or description for organizations and service
accounts; client ID, name or description for OAuth clients; and label for API
keys. `%`, `_`, quotes and backslashes are literal input. Whitespace-only
queries select the unfiltered collection. Case handling follows the backend's
existing `ILIKE` (PostgreSQL) or `LIKE` (SQLite) behavior. The API-key
`ownerType`, `userId` and `serviceAccountId` filters all combine with `q` and
the cursor; contradictory owner filters yield an empty result. The users
listing's `organizationId` filter keeps only the members of that organization
and combines with `q` and the cursor.

The SQL query returns at most the requested number of rows plus one to detect
the next page, without running a count query. Finding and ordering matching
rows may still require more database work. Composite indexes support ordered
seeks at any page depth; the users' membership filter probes
`user_organizations` by its (`org_id`, `user_id`) index instead of reading the
whole memberships table. PostgreSQL uses per-column GIN trigram indexes. Its
migration installs the trusted `pg_trgm` extension in `public`; the migration
role needs the database's `CREATE` privilege and permission to create in that
schema. If an operator preinstalls the extension, it must be in `public`.
See PostgreSQL's [pg_trgm index support](https://www.postgresql.org/docs/17/pgtrgm.html#PGTRGM-INDEX).

SQLite uses external-content FTS5 trigram indexes, populated for existing
rows by the migration and maintained by insert, update and delete triggers.
The indexed phrase narrows candidates and the escaped LIKE predicate checks
the final result. See the [FTS5 trigram tokenizer](https://www.sqlite.org/fts5.html#the_trigram_tokenizer).
Queries shorter than three Unicode characters cannot use
trigrams and may scan rows on either backend. Search indexes add storage and write work;
they do not cache authorization or identity state.

The separate admin-key and outbox listings retain their own pagination
contracts. Session listings use their own cursor contract.

## Organization members

`GET /admin/users/organizations/{org_id}` lists the members of one
organization with their `role` and `memberSince`. It keeps page numbers:
`limit` (default 20, maximum 100) and `offset`, with a `total` in the response.
`q` follows the rules of `GET /admin/users`: a literal substring of email,
given name, family name or nickname; a whitespace-only query keeps every
member; a NUL character returns `400 request.invalid` with `params.field` set
to `q`. `total` counts the members that match `q`. This route ignores unknown
query parameters.

```http
GET /admin/users/organizations/01JZ0000000000000000000001?q=ada&limit=20&offset=0
```

## Invitations

`GET /admin/users/invitations` uses the cursor pagination above. `q` matches a
fragment of the invited address, `status` is `pending` or `expired`, and
`organizationId` keeps the invitations to one organization. All of them
combine with each other and with the cursor:

```http
GET /admin/users/invitations?organizationId=01JZ0000000000000000000001&status=pending&q=ada
```

An index on organization, creation time and ID serves these pages, so reading
one organization does not scan the invitations of the others. To resend or
revoke an invitation only when it belongs to an organization, see
[the multi-org guide](multi-org-guide.md#invitations-of-one-organization).

## ID filters

| GET endpoint | Optional ID filters |
|:--|:--|
| `/admin/users` | `organizationId` |
| `/admin/users/invitations` | `organizationId` |
| `/admin/api-keys` | `userId`, `serviceAccountId` |
| `/admin/outbox-events` | `eventId`, `operationId` |
| `/admin/sessions` | `userId`, `organizationId`, `clientId` |

Omit an ID filter to leave it unset. An empty value or one containing a NUL
character (`%00`) returns `400 request.invalid` before the list query runs.
The response names the query parameter in `params.field`. For example,
`GET /admin/sessions?clientId=` returns `400` with `params.field` set to
`clientId`. An unknown ID returns `200` with an empty `data` array.
