import { DatabaseSync } from "node:sqlite";

const rate = (burst, interval) => ({
  strategy: "gcra",
  params: { max_burst: burst, replenish_1_per: interval },
});

export const gateway = {
  schema: "stargate/v1",
  ingress: { limit: "ingress", timeout: "250ms" },
  limits: {
    default: rate(100000, "1ms"),
    ingress: rate(100000, "1ms"),
    standard: rate(120, "500ms"),
  },
  http: {
    upstreams: {
      catalog: {
        targets: [{ url: "https://catalog.example.com" }],
        load_balancer: { strategy: "round_robin" },
      },
      reports: {
        targets: [{ url: "https://reports.example.com" }],
        load_balancer: { strategy: "round_robin" },
      },
    },
    services: {
      catalog: { kind: "load_balancer", upstream: "catalog" },
      reports: { kind: "load_balancer", upstream: "reports" },
      maintenance: {
        kind: "direct_response",
        status: 503,
        body: {
          json: { message: "Scheduled maintenance", retryAfterSeconds: 600 },
        },
      },
    },
    middlewares: {
      "strip-api": { kind: "strip_prefix", prefixes: ["/api"] },
      "request-origin": {
        kind: "request_headers",
        set: [{ name: "x-application", value: "workspace" }],
      },
    },
    policies: {
      "signed-in": { kind: "auth", strategies: ["jwt", "api_key"] },
      "standard-rate": { kind: "rate_limit", limit: "standard" },
    },
    routers: {
      catalog: {
        match: {
          all: [
            { host: { eq: "api.example.com" } },
            { path: { prefix: "/api/catalog" } },
          ],
        },
        service: "catalog",
        middlewares: ["strip-api", "request-origin"],
        policies: ["signed-in", "standard-rate"],
      },
      reports: {
        match: {
          all: [
            { host: { eq: "api.example.com" } },
            { path: { prefix: "/api/reports" } },
          ],
        },
        service: "reports",
        policies: ["signed-in"],
      },
    },
  },
};

export const policies = `# @id catalog-read
# @description Members can browse the shared catalog
ALLOW user FOR "catalog:READ" WHEN user.role == "member" OR user.role == "admin";

# @id reports-admin
# @description Administrators can manage reports
ALLOW user FOR "reports:*" WHEN user.role == "admin";

# @id archive-protection
# @description Archived records cannot be deleted
DENY user FOR "catalog:DELETE" WHEN resource.archived == true;
`;

export async function seed(api, token) {
  const create = (route, body) => api(`/admin/${route}`, body, token);
  const organizations = [];
  for (const [name, description, region] of [
    ["North Meadow", "Research and shared services", "Europe"],
    ["River Workshop", "Planning and field operations", "Americas"],
    ["Cedar Studio", "Design and publishing", "Asia Pacific"],
  ]) {
    organizations.push(
      await create("organizations", {
        name,
        description,
        attrs: { region, plan: "standard" },
      }),
    );
  }
  const users = [];
  for (const [index, [givenName, familyName, nickname, role]] of [
    ["Mira", "Vale", "mira.vale", "admin"],
    ["Leo", "Rowan", "leo.rowan", "member"],
    ["Nora", "Finch", "nora.finch", "owner"],
    ["Eli", "Brook", "eli.brook", "member"],
  ].entries()) {
    const email = `${nickname}@example.com`;
    const password = "Silver-Willow-7359!";
    users.push(
      await create("users", {
        email,
        password,
        givenName,
        familyName,
        nickname,
        attrs: {
          department: index % 2 ? "Operations" : "Research",
          locale: "en",
          access: { reports: true },
        },
        membership: {
          organizationId: organizations[index % organizations.length].id,
          role,
        },
      }),
    );
    await api("/account/login", { username: email, password });
  }
  await api(
    `/admin/users/${users[0].id}/organizations/${organizations[1].id}`,
    { role: "member" },
    token,
    "PUT",
  );
  for (const [givenName, familyName] of [
    ["Ada", "Wren"],
    ["Finn", "Moss"],
  ]) {
    await create("users/invitations", {
      email: `${givenName.toLowerCase()}.${familyName.toLowerCase()}@example.com`,
      givenName,
      familyName,
      membership: { organizationId: organizations[0].id, role: "member" },
      locale: "en",
    });
  }
  for (const [index, name] of [
    "Catalog Publisher",
    "Report Scheduler",
    "Archive Reader",
  ].entries()) {
    const account = await create("service-accounts", {
      name,
      description: `${name} automation`,
      orgId: organizations[index].id,
      attrs: { plan: "standard" },
    });
    await create("api-keys", {
      label: `${name} key`,
      serviceAccountId: account.id,
      attrs: { environment: "demo" },
    });
  }
  await create("api-keys", {
    label: "Mira development",
    userId: users[0].id,
    orgId: organizations[0].id,
    attrs: { purpose: "catalog preview" },
  });
  for (const [label, permissions] of [
    ["Operations observer", ["health:read", "overview:read", "sessions:read"]],
    ["Directory manager", ["users:read", "users:create", "organizations:read"]],
  ])
    await create("admin-keys", { label, permissions });
  for (const [clientId, name] of [
    ["workspace-portal", "Workspace Portal"],
    ["field-notes", "Field Notes"],
  ]) {
    await create("oauth/clients", {
      clientId,
      name,
      description: `${name} web application`,
      tokenEndpointAuthMethod: "none",
      grantTypes: ["authorization_code", "refresh_token"],
      responseTypes: ["code"],
      redirectUris: [`https://${clientId}.example.com/auth/callback`],
      initiateLoginUri: `https://${clientId}.example.com/login`,
      scopes: ["openid", "email", "profile", "offline_access"],
      audiences: ["https://api.example.com"],
      attrs: { team: "Operations" },
    });
  }
  await create("oauth/clients", {
    clientId: "ledger-desk",
    name: "Ledger Desk",
    description: "Ledger Desk back office",
    tokenEndpointAuthMethod: "client_secret_basic",
    grantTypes: ["authorization_code", "refresh_token"],
    responseTypes: ["code"],
    redirectUris: ["https://ledger-desk.example.com/auth/callback"],
    postLogoutRedirectUris: ["https://ledger-desk.example.com/signed-out"],
    initiateLoginUri: "https://ledger-desk.example.com/login",
    scopes: ["openid", "email", "profile", "offline_access"],
    audiences: ["https://api.example.com"],
    attrs: { team: "Finance" },
  });
  return { userEmail: users[0].email, organizationName: organizations[0].name };
}

const stamp = (modifier) =>
  `strftime('%Y-%m-%dT%H:%M:%fZ', created_at, ${modifier})`;

// After the newest event, which stays pending: a few recent delivery states,
// then archived history. One rejection carries a code the Console does not know.
const recentDeliveries = [
  { attempts: 1, nextSend: "+15 minutes" },
  { attempts: 3, nextSend: "+60 minutes" },
  { attempts: 2, outcome: "dead_lettered", reason: "hash_conflict" },
  { attempts: 2, outcome: "duplicate" },
  { attempts: 1, outcome: "dead_lettered", reason: "retired_schema" },
];

/**
 * Edge runs no relay, so every audit event stays pending. Record the later
 * delivery states directly in the server's temporary database.
 */
export function seedOutboxStates(database) {
  const db = new DatabaseSync(database);
  try {
    db.exec("PRAGMA busy_timeout = 5000");
    const publish = db.prepare(
      `UPDATE outbox_events SET published_at = ${stamp("'+2 seconds'")},
         publish_attempts = ?, next_publish_at = ${stamp("?")} WHERE seq = ?`,
    );
    const acknowledge = db.prepare(
      `UPDATE outbox_events SET published_at = ${stamp("'+2 seconds'")},
         publish_attempts = ?, ack_outcome = ?, ack_reason = ?,
         acked_at = ${stamp("'+5 seconds'")} WHERE seq = ?`,
    );
    const [, ...older] = db
      .prepare("SELECT seq FROM outbox_events ORDER BY seq DESC")
      .all()
      .map(({ seq }) => seq);
    if (older.length <= recentDeliveries.length)
      throw new Error("Too few audit events to show every delivery state");
    db.exec("BEGIN IMMEDIATE");
    older.forEach((seq, index) => {
      const delivery = recentDeliveries[index] ?? {
        attempts: 1,
        outcome: "stored",
      };
      if (delivery.outcome)
        acknowledge.run(
          delivery.attempts,
          delivery.outcome,
          delivery.reason ?? null,
          seq,
        );
      else publish.run(delivery.attempts, delivery.nextSend, seq);
    });
    db.exec("COMMIT");
  } finally {
    db.close();
  }
}
