import type { PrivatePoolEvent, PrivatePoolHealth, SelfHostedRelayNode } from "../types/remote";
import { poolEventRoute } from "../utils/privateRelayPriority";

type Translate = (key: string) => string;

const stateKeys = {
  healthy: "hosts.poolHealthy",
  degraded: "hosts.poolDegraded",
  open: "hosts.poolOpen",
  half_open: "hosts.poolHalfOpen",
  unknown: "hosts.poolUnknown",
} satisfies Record<PrivatePoolHealth["state"], string>;

const reasonKeys = {
  selected: "hosts.poolSelected",
  disconnected: "hosts.poolDisconnected",
  failover: "hosts.poolFailover",
  p2p: "hosts.poolP2p",
  failed: "hosts.poolFailed",
} satisfies Record<PrivatePoolEvent["reason"], string>;

const measured = (n: number | null, unit = " ms") =>
  n != null && Number.isFinite(n) ? Math.round(n) + unit : "—";

export function PoolHealthLine({ health, t }: { health: PrivatePoolHealth; t: Translate }) {
  const warning = health.state === "open" || health.state === "degraded";
  return (
    <div style={{ display: "flex", flexWrap: "wrap", columnGap: 12, rowGap: 4, fontVariantNumeric: "tabular-nums" }}>
      <strong style={{ color: warning ? "#d97706" : "var(--text-strong)" }}>
        {t(stateKeys[health.state] ?? stateKeys.unknown)}
        {health.retry_ms > 0 && ` · ${Math.ceil(health.retry_ms / 1000)} s`}
      </strong>
      <span>{t("hosts.poolLocal")} {measured(health.rtt_ms)}</span>
      <span>{t("hosts.poolHost")} {measured(health.host_rtt_ms)}</span>
      <span>{t("hosts.poolJitter")} {measured(health.rtt_ms == null ? null : health.jitter_ms)}</span>
      <span>{health.load_kind === "signal_slots"
        ? t("hosts.poolSignalSlots")
        : health.load_kind === "session_slots" ? t("hosts.poolSessionSlots") : t("hosts.poolLoad")
      } {measured(health.load_percent, "%")}</span>
      <span>{t("hosts.poolFailures")} {health.failures}</span>
      <span>{t("hosts.poolCost")} {measured(health.score, "")}</span>
    </div>
  );
}

export function PoolHistory({ nodes, events, t }: {
  nodes: readonly Pick<SelfHostedRelayNode, "id">[];
  events: readonly PrivatePoolEvent[];
  t: Translate;
}) {
  return (
    <details style={{ fontSize: 12, color: "var(--text-secondary)" }}>
      <summary style={{ cursor: "pointer", fontWeight: 600 }}>{t("hosts.poolHistory")}</summary>
      {!events.length && <p>{t("hosts.poolHistoryEmpty")}</p>}
      <ol style={{ maxHeight: 220, overflowY: "auto", listStyle: "none", padding: 0, margin: "6px 0" }}>
        {events.slice(0, 50).map((event, index) => (
          <li key={`${event.at_ms}-${index}`} style={{
            display: "flex", flexWrap: "wrap", gap: 8, padding: "5px 0",
            borderBottom: "1px solid var(--border-subtle)", fontVariantNumeric: "tabular-nums",
          }}>
            <time>{new Date(event.at_ms).toLocaleString()}</time>
            <span>{t(reasonKeys[event.reason] ?? stateKeys.unknown)}</span>
            <strong>{poolEventRoute(nodes, event.node_id, event.previous_id)}</strong>
          </li>
        ))}
      </ol>
    </details>
  );
}
