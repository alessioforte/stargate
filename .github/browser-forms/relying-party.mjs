// A minimal relying party for the native form check: two HTTPS origins that
// record every request they receive. The check reads those records to assert
// the Origin of the form posts and the redirect that follows a form_post
// submission, and the pages give the browser a visible destination to reach.
//
// Origin A is the client's registered origin (login, form_post and logout
// callbacks); origin B is a second origin of the same client, the destination
// of the redirect after the form_post submission.

import { createServer } from "node:https";

const BODY_LIMIT = 64 * 1024;

export async function startRelyingParty({ tls, originA, originB }) {
  const requests = [];
  const servers = [];
  try {
    servers.push(
      await listen(tls, new URL(originA).port, (req, res) =>
        handle(req, res, requests, originB),
      ),
    );
    servers.push(
      await listen(tls, new URL(originB).port, (req, res) =>
        handle(req, res, requests, originB),
      ),
    );
  } catch (error) {
    await Promise.all(servers.map(close));
    throw error;
  }

  return {
    requests,
    async close() {
      await Promise.all(servers.map(close));
    },
  };
}

async function handle(req, res, requests, originB) {
  const url = new URL(req.url, "https://relying-party.invalid");
  if (req.method === "POST" && url.pathname === "/form-post-cb") {
    const body = await readBody(req);
    requests.push({
      method: req.method,
      path: url.pathname,
      origin: req.headers.origin ?? null,
      body,
    });
    // The form_post page's action is origin A; the client then continues to
    // its own second origin. A `form-action` restriction on the page would
    // stop this redirect, which is what the check exercises.
    res.writeHead(302, {
      Location: `${originB}/done?${body}`,
      "Cache-Control": "no-store",
    });
    res.end();
    return;
  }

  requests.push({
    method: req.method,
    path: url.pathname,
    origin: req.headers.origin ?? null,
  });
  const fields = Object.fromEntries(url.searchParams);
  switch (url.pathname) {
    case "/login-cb":
      return html(res, "Login callback", "login-cb", fields);
    case "/logout-cb":
      return html(res, "Logout callback", "logout-cb", fields);
    case "/done":
      return html(res, "Second origin", "done", fields);
    default:
      res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
      res.end("not found");
  }
}

function html(res, title, marker, fields) {
  const rows = Object.entries(fields)
    .map(
      ([name, value]) =>
        `<p>${escapeHtml(name)}: <code id="${escapeHtml(name)}">${escapeHtml(value)}</code></p>`,
    )
    .join("");
  const body = `<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>${title}</title></head>
<body><main id="${marker}"><h1>${title}</h1>${rows}</main></body>
</html>
`;
  res.writeHead(200, {
    "Content-Type": "text/html; charset=utf-8",
    "Cache-Control": "no-store",
  });
  res.end(body);
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    let body = "";
    req.setEncoding("utf8");
    req.on("data", (chunk) => {
      body += chunk;
      if (body.length > BODY_LIMIT) {
        reject(new Error("relying party body limit exceeded"));
        req.destroy();
      }
    });
    req.on("end", () => resolve(body));
    req.on("error", reject);
  });
}

function escapeHtml(value) {
  return String(value).replace(
    /[&<>"']/g,
    (character) =>
      ({
        "&": "&amp;",
        "<": "&lt;",
        ">": "&gt;",
        '"': "&quot;",
        "'": "&#39;",
      })[character],
  );
}

function listen(tls, port, handler) {
  const server = createServer(tls, handler);
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(Number(port), "127.0.0.1", () => {
      server.removeListener("error", reject);
      resolve(server);
    });
  });
}

function close(server) {
  return new Promise((resolve) => server.close(resolve));
}
