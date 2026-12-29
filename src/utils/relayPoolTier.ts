import type { OfficialRelayNodeCert } from "../types/remote";

export type RelayPoolGroupKey = "premium" | "official" | "standard" | "onboarding";

export interface RelayPoolGroupMeta {
  key: RelayPoolGroupKey;
  order: number;
  labelKey: string;
  shortTagKey: string;
  descKey: string;
  badgeBg: string;
  badgeBorder: string;
  badgeText: string;
}

export const RELAY_POOL_GROUPS: Record<RelayPoolGroupKey, RelayPoolGroupMeta> = {
  premium: {
    key: "premium",
    order: 0,
    labelKey: "hosts.relayPoolPremiumLabel",
    shortTagKey: "hosts.relayPoolPremiumShort",
    descKey: "hosts.relayPoolPremiumDesc",
    badgeBg: "rgba(245, 158, 11, 0.16)",
    badgeBorder: "rgba(245, 158, 11, 0.42)",
    badgeText: "#d97706",
  },
  official: {
    key: "official",
    order: 1,
    labelKey: "hosts.relayPoolOfficialLabel",
    shortTagKey: "hosts.relayPoolOfficialShort",
    descKey: "hosts.relayPoolOfficialDesc",
    badgeBg: "rgba(37, 99, 235, 0.12)",
    badgeBorder: "rgba(37, 99, 235, 0.34)",
    badgeText: "#2563eb",
  },
  standard: {
    key: "standard",
    order: 2,
    labelKey: "hosts.relayPoolStandardLabel",
    shortTagKey: "hosts.relayPoolStandardShort",
    descKey: "hosts.relayPoolStandardDesc",
    badgeBg: "rgba(100, 116, 139, 0.14)",
    badgeBorder: "rgba(100, 116, 139, 0.32)",
    badgeText: "var(--text-secondary)",
  },
  onboarding: {
    key: "onboarding",
    order: 3,
    labelKey: "hosts.relayPoolOnboardingLabel",
    shortTagKey: "hosts.relayPoolOnboardingShort",
    descKey: "hosts.relayPoolOnboardingDesc",
    badgeBg: "rgba(148, 163, 184, 0.14)",
    badgeBorder: "rgba(148, 163, 184, 0.32)",
    badgeText: "var(--text-muted)",
  },
};

export function classifyRelayPoolGroup(node: OfficialRelayNodeCert): RelayPoolGroupKey {
  const tier = (node.pool_tier ?? "").trim().toLowerCase();
  const kind = (node.pool_kind ?? "").trim().toLowerCase();
  if (tier === "premium") {
    return "premium";
  }
  if (kind === "community_contributed") {
    if (tier === "onboarding") {
      return "onboarding";
    }
    return "standard";
  }
  return "official";
}

export function relayPoolShortTag(
  node: OfficialRelayNodeCert,
  t: (key: string) => string
): string {
  const meta = RELAY_POOL_GROUPS[classifyRelayPoolGroup(node)];
  return t(meta.shortTagKey);
}

export function sortRelayNodesByPool(nodes: OfficialRelayNodeCert[]): OfficialRelayNodeCert[] {
  return [...nodes].sort((a, b) => {
    const ga = RELAY_POOL_GROUPS[classifyRelayPoolGroup(a)].order;
    const gb = RELAY_POOL_GROUPS[classifyRelayPoolGroup(b)].order;
    if (ga !== gb) return ga - gb;
    return a.display_name.localeCompare(b.display_name);
  });
}

export function groupRelayNodesByPool(
  nodes: OfficialRelayNodeCert[]
): Array<{ meta: RelayPoolGroupMeta; nodes: OfficialRelayNodeCert[] }> {
  const buckets: Record<RelayPoolGroupKey, OfficialRelayNodeCert[]> = {
    premium: [],
    official: [],
    standard: [],
    onboarding: [],
  };
  for (const node of nodes) {
    buckets[classifyRelayPoolGroup(node)].push(node);
  }
  const orderedKeys: RelayPoolGroupKey[] = ["premium", "official", "standard", "onboarding"];
  return orderedKeys
    .filter((k) => buckets[k].length > 0)
    .map((k) => ({
      meta: RELAY_POOL_GROUPS[k],
      nodes: buckets[k].sort((a, b) => a.display_name.localeCompare(b.display_name)),
    }));
}
