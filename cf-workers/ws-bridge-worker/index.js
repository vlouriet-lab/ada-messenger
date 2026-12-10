// Cloudflare Worker front door for an existing ADA bridge origin.
// Any user or community can deploy this worker on their own Cloudflare account
// to front their own ada-bridge-node origin without any author infrastructure.
//
// Required Cloudflare Worker environment variables (set in wrangler.toml secrets):
//   BRIDGE_ORIGIN — absolute HTTPS URL of the backend bridge (e.g. https://bridge.example.com)
//   BRIDGE_TOKEN  — MANDATORY pre-shared secret that clients must provide in the
//                   Authorization header as "Bearer <BRIDGE_TOKEN>".
//                   Fail-closed: empty/unset BRIDGE_TOKEN refuses all traffic.
//   BRIDGE_PATH   — (optional) path to proxy; defaults to /ada

const DEFAULT_BRIDGE_PATH = "/ada";
const encoder = new TextEncoder();

const ALLOWED_UPGRADE_HEADERS = [
  "upgrade",
  "connection",
  "sec-websocket-key",
  "sec-websocket-version",
  "sec-websocket-protocol",
  "sec-websocket-extensions",
  "user-agent",
];

function constantTimeEqual(a, b) {
  if (typeof a !== "string" || typeof b !== "string") {
    return false;
  }
  const ab = encoder.encode(a);
  const bb = encoder.encode(b);
  const maxLen = Math.max(ab.length, bb.length);
  let diff = ab.length ^ bb.length;
  for (let i = 0; i < maxLen; i += 1) {
    diff |= (ab[i] ?? 0) ^ (bb[i] ?? 0);
  }
  return diff === 0;
}

function websocketUpgradeRequested(request) {
  const upgrade = request.headers.get("Upgrade");
  return typeof upgrade === "string" && upgrade.toLowerCase() === "websocket";
}

function buildProxyRequest(request, targetUrl) {
  // Strict header allowlist: never forward cookies, Authorization, X-Forwarded-*,
  // CF-*, or arbitrary client headers to the origin.
  const headers = new Headers();
  headers.set("Host", targetUrl.host);
  for (const name of ALLOWED_UPGRADE_HEADERS) {
    const val = request.headers.get(name);
    if (val !== null) {
      headers.set(name, val);
    }
  }
  const peerHint = (request.headers.get("X-Ada-Peer") || "").trim().toLowerCase();
  if (/^[0-9a-f]{64}$/.test(peerHint)) {
    headers.set("X-Ada-Peer", peerHint);
  }

  return new Request(targetUrl.toString(), {
    method: request.method,
    headers,
    body: request.body,
    redirect: "manual",
  });
}

export default {
  async fetch(request, env) {
    if (!websocketUpgradeRequested(request)) {
      return new Response("Expected WebSocket upgrade", {
        status: 426,
        headers: { Upgrade: "websocket" },
      });
    }

    // Fail-closed pre-shared-secret authentication (constant-time).
    const expectedToken = (env.BRIDGE_TOKEN || "").trim();
    if (!expectedToken) {
      return new Response("BRIDGE_TOKEN is not configured", { status: 503 });
    }
    const authHeader = request.headers.get("Authorization") || "";
    const providedToken = authHeader.startsWith("Bearer ")
      ? authHeader.slice("Bearer ".length).trim()
      : "";
    if (!providedToken || !constantTimeEqual(providedToken, expectedToken)) {
      // Use 404 instead of 401 to avoid fingerprinting the Worker as an ADA bridge.
      return new Response("Not Found", { status: 404 });
    }

    const bridgeOrigin = (env.BRIDGE_ORIGIN || "").trim();
    if (!bridgeOrigin) {
      return new Response("BRIDGE_ORIGIN is not configured", { status: 500 });
    }

    let targetUrl;
    try {
      targetUrl = new URL(bridgeOrigin);
    } catch {
      return new Response("BRIDGE_ORIGIN must be an absolute https URL", { status: 500 });
    }

    if (targetUrl.protocol !== "https:") {
      return new Response("BRIDGE_ORIGIN must use the https: scheme", { status: 500 });
    }

    const incomingUrl = new URL(request.url);
    const bridgePath = (env.BRIDGE_PATH || DEFAULT_BRIDGE_PATH).trim() || DEFAULT_BRIDGE_PATH;
    if (incomingUrl.pathname !== bridgePath) {
      return new Response("Not Found", { status: 404 });
    }

    targetUrl.pathname = bridgePath;
    // Do not forward arbitrary query strings to the origin.
    targetUrl.search = "";

    return fetch(buildProxyRequest(request, targetUrl));
  },
};