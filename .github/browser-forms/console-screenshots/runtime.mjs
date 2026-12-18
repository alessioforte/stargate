import { spawn } from "node:child_process";
import { once } from "node:events";
import {
  cp,
  mkdir,
  mkdtemp,
  readFile,
  rm,
  access,
  writeFile,
} from "node:fs/promises";
import net from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { startSmtp } from "./smtp.mjs";
import { gateway, policies, seed, seedOutboxStates } from "./seed.mjs";

export const admin = {
  email: "julia.arden@example.com",
  password: "Quiet-Meadow-4821!",
  name: "Julia Arden",
  nickname: "julia.arden",
};

async function freePort() {
  const server = net.createServer();
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const port = server.address().port;
  await new Promise((resolve) => server.close(resolve));
  return port;
}

function launch(binary, args, cwd, env) {
  const child = spawn(binary, args, {
    cwd,
    env,
    stdio: ["ignore", "pipe", "pipe"],
  });
  let logs = "";
  for (const stream of [child.stdout, child.stderr]) {
    stream.on("data", (chunk) => {
      logs = (logs + chunk).slice(-20000);
    });
  }
  // Register before an early startup failure; callers can always await completion.
  const done = new Promise((resolve) => {
    child.once("error", (error) => resolve({ error }));
    child.once("exit", (code, signal) => resolve({ code, signal }));
  });
  return {
    child,
    done,
    logs: () => logs,
    async stop() {
      if (child.exitCode !== null || child.signalCode !== null) return;
      const timer = setTimeout(() => child.kill("SIGKILL"), 10000);
      child.kill("SIGTERM");
      await done;
      clearTimeout(timer);
    },
  };
}

export async function startRuntime(root, signal) {
  const artifact = (key, fallback) =>
    path.resolve(process.env[key] ?? path.join(root, fallback));
  const binary = artifact("STARGATE_BIN", "target/debug/stargate");
  const auth = artifact("AUTH_APP_DIR", ".stargate/apps/auth");
  const consoleApp = artifact("CONSOLE_APP_DIR", ".stargate/apps/console");
  const mail = artifact("TRANSACTIONAL_DIR", ".stargate/transactional");
  for (const file of [
    binary,
    path.join(auth, "login.html"),
    path.join(consoleApp, "index.html"),
    path.join(mail, "subjects.json"),
  ]) {
    await access(file).catch(() => {
      throw new Error(
        `Missing build artifact: ${file}; see the screenshot README`,
      );
    });
  }
  const workDir = await mkdtemp(
    path.join(tmpdir(), "stargate-console-screenshots-"),
  );
  let smtp;
  let server;
  let bootstrap;
  const previousTmp = process.env.TMPDIR;
  const close = async () => {
    if (bootstrap) await bootstrap.stop();
    if (server) await server.stop();
    if (smtp) await smtp.close();
    if (previousTmp === undefined) delete process.env.TMPDIR;
    else process.env.TMPDIR = previousTmp;
    await rm(workDir, { recursive: true, force: true });
  };
  try {
    await mkdir(path.join(workDir, "tmp"));
    process.env.TMPDIR = path.join(workDir, "tmp");
    smtp = await startSmtp();
    const port = await freePort();
    const healthPort = await freePort();
    const origin = `http://127.0.0.1:${port}`;
    const state = path.join(workDir, ".stargate");
    await mkdir(state);
    await cp(mail, path.join(state, "transactional"), { recursive: true });
    await writeFile(path.join(state, "config.yaml"), JSON.stringify(gateway));
    await writeFile(path.join(state, "policies"), policies);
    const env = { ...process.env };
    const example = await readFile(path.join(root, ".env.example"), "utf8");
    for (const match of example.matchAll(/^#? ?([A-Z][A-Z0-9_]*)=/gm))
      delete env[match[1]];
    for (const key of Object.keys(env)) {
      if (/^(LISTENER_|OTEL_|GOOGLE_OAUTH_|GITHUB_OAUTH_)/.test(key))
        delete env[key];
    }
    Object.assign(env, {
      DATA_PATH: state,
      CONFIG_PATH: state,
      JWT_ISSUER: origin,
      STARGATE_RUNTIME_PROFILE: "edge",
      MFA_MODE: "off",
      SIGNUP_MODE: "invite",
      AUTH_APP_DIR: auth,
      CONSOLE_APP_DIR: consoleApp,
      CONSOLE_PUBLIC_URL: origin,
      LISTENERS: "preview,health",
      LISTENER_PREVIEW_ADDRESS: `127.0.0.1:${port}`,
      LISTENER_PREVIEW_PLANES: "identity,admin,gateway",
      LISTENER_PREVIEW_TLS: "false",
      LISTENER_HEALTH_ADDRESS: `127.0.0.1:${healthPort}`,
      LISTENER_HEALTH_PLANES: "management",
      SMTP_HOST: "127.0.0.1",
      SMTP_PORT: String(smtp.port),
      SMTP_TLS: "none",
      SMTP_FROM: "Console Demo <noreply@example.com>",
      SERVER_DRAIN_DELAY_SECS: "0",
      SERVER_SHUTDOWN_TIMEOUT_SECS: "2",
      LOG_FORMAT: "json",
      RUST_LOG: "warn",
      OTEL_ENABLED: "false",
    });
    bootstrap = launch(
      binary,
      [
        "admin",
        "bootstrap",
        "--email",
        admin.email,
        "--password",
        admin.password,
        "--name",
        admin.name,
        "--nickname",
        admin.nickname,
      ],
      workDir,
      env,
    );
    const boot = await bootstrap.done;
    if (boot.code !== 0)
      throw new Error(`Bootstrap failed: ${boot.error ?? bootstrap.logs()}`);
    signal.throwIfAborted();
    server = launch(binary, [], workDir, env);
    const deadline = Date.now() + 60000;
    while (true) {
      signal.throwIfAborted();
      if (server.child.exitCode !== null)
        throw new Error(`Stargate exited: ${server.logs()}`);
      try {
        if (
          (
            await fetch(`http://127.0.0.1:${healthPort}/readyz`, {
              signal: AbortSignal.any([signal, AbortSignal.timeout(1000)]),
            })
          ).ok
        )
          break;
      } catch {
        signal.throwIfAborted();
      }
      if (Date.now() > deadline)
        throw new Error(`Stargate not ready: ${server.logs()}`);
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    async function api(route, body, token, method = "POST") {
      const response = await fetch(`${origin}${route}`, {
        method,
        signal: AbortSignal.any([signal, AbortSignal.timeout(15000)]),
        headers: {
          "content-type": "application/json",
          ...(token ? { authorization: `Bearer ${token}` } : {}),
        },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      });
      if (!response.ok)
        throw new Error(
          `${method} ${route}: ${response.status} ${await response.text()}`,
        );
      return response.status === 204 ? null : response.json();
    }
    const token = (
      await api("/account/login", {
        username: admin.email,
        password: admin.password,
      })
    ).accessToken;
    const data = await seed(api, token);
    seedOutboxStates(path.join(state, "sqlite.db"));
    if (smtp.messages() < 2)
      throw new Error("Invitations were not delivered to the SMTP sink");
    return {
      origin,
      data,
      close,
      logs: server.logs,
      workDir,
      port,
      healthPort,
      smtpPort: smtp.port,
    };
  } catch (error) {
    await close();
    throw error;
  }
}
