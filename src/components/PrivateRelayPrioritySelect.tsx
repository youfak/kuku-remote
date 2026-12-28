import { isWebControllerRuntime } from "../api/remote";
import {
  OFFICIAL_RELAY_OVERRIDE_ID,
  PRIVATE_RELAY_POOL_ID,
  type SelfHostedRelayNode,
} from "../types/remote";
import { resolveSelfHostedPriority } from "../utils/privateRelayPriority";
import { KrSelect } from "./KrSelect";

export function PrivateRelayPrioritySelect({
  nodes, selectedId, onChange, t, showAddress = false,
}: {
  nodes: SelfHostedRelayNode[];
  selectedId: string;
  onChange: (id: string) => void;
  t: (key: string) => string;
  showAddress?: boolean;
}) {
  const active = resolveSelfHostedPriority(selectedId, nodes);
  const poolSelected = active === PRIVATE_RELAY_POOL_ID;
  const poolAvailable = !isWebControllerRuntime() && (nodes.length > 0 || poolSelected);
  const options = nodes.map((node) => {
    const url = node.link_mode && node.link_mode !== "auto" && node.https_url
      ? node.https_url : node.ws_url;
    return { value: node.id, label: showAddress ? `${node.name} (${url})` : node.name };
  });
  if (poolAvailable) {
    options.push({ value: PRIVATE_RELAY_POOL_ID, label: t("hosts.privateRelayPool") });
  }
  options.push(options.length
    ? { value: OFFICIAL_RELAY_OVERRIDE_ID, label: t("hosts.selfHostedOfficialOverrideOpt") }
    : { value: "", label: t("hosts.selfHostedDisabledOpt") });
  return (
    <>
      <KrSelect
        className="kr-input"
        ariaLabel={t("hosts.selfHostedSelectLabel")}
        value={nodes.length || poolSelected ? active ?? "" : ""}
        onChange={onChange}
        options={options}
      />
      {poolAvailable && (
        <small style={{ fontSize: 12, color: "var(--text-secondary)" }}>
          {t("hosts.privateRelayPoolHint")}
        </small>
      )}
    </>
  );
}
