import type { NextConfig } from "next";
import { PHASE_DEVELOPMENT_SERVER } from "next/constants";

// Production: static export embedded into the Go binary (served from web/out).
// Development: `next dev` proxies API/OAuth/MCP calls to the Go server on :8080.
export default function config(phase: string): NextConfig {
  if (phase === PHASE_DEVELOPMENT_SERVER) {
    const backend = process.env.CLAUDE_CALL_BACKEND ?? "http://localhost:8080";
    return {
      trailingSlash: true,
      async rewrites() {
        return [
          { source: "/api/:path*", destination: `${backend}/api/:path*` },
          { source: "/oauth/authorize", destination: `${backend}/oauth/authorize` },
        ];
      },
    };
  }
  return {
    output: "export",
    trailingSlash: true,
    images: { unoptimized: true },
  };
}
