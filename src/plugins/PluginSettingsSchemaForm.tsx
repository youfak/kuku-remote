import { RotateCcw, Shield } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { KrSelect } from "../components/KrSelect";
import { pluginRegistry, usePluginConfig } from "./pluginRegistry";
import type {
  OfficialPluginDescriptor,
  PluginSettingScope,
} from "./pluginTypes";

export function PluginSettingsSchemaForm({
  plugin,
  t,
  scopeFilter,
}: {
  plugin: OfficialPluginDescriptor;
  t: (key: string, params?: Record<string, string | number>) => string;
  scopeFilter?: readonly PluginSettingScope[];
}) {
  const values = usePluginConfig(plugin.id);
  const fields = scopeFilter
    ? plugin.settingsSchema.filter((f) => scopeFilter.includes(f.scope))
    : plugin.settingsSchema;

  if (fields.length === 0) {
    if (plugin.hasRichSettingsPanel) {
      return null;
    }
    return (
      <div className="rounded-lg border border-border/70 bg-muted/30 px-3 py-2.5 text-xs text-muted-foreground">
        {t("plugins.noSchemaSettings")}
      </div>
    );
  }

  return (
    <div className="ku-plugins-schema-list">
      {fields.map((field) => {
        const val = values[field.key];
        const scopeLabel =
          field.scope === "host"
            ? t("plugins.scopeHost")
            : field.scope === "shared"
              ? t("plugins.scopeShared")
              : t("plugins.scopeController");

        return (
          <div
            key={field.key}
            className="ku-plugins-schema-item"
          >
            <div className="flex items-start justify-between gap-3">
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="text-xs font-semibold text-foreground">
                    {t(field.labelKey)}
                  </span>
                  <Badge variant="outline" className="font-normal">
                    {scopeLabel}
                  </Badge>
                  {field.type === "secret" && (
                    <Badge variant="secondary" className="font-normal">
                      <Shield />
                      {t("plugins.secretEncryptedBadge")}
                    </Badge>
                  )}
                </div>
                {field.descKey && (
                  <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
                    {t(field.descKey)}
                  </p>
                )}
              </div>

              {field.type === "boolean" && (
                <Switch
                  checked={Boolean(val)}
                  onCheckedChange={(checked) => {
                    pluginRegistry.updatePluginConfig(plugin.id, {
                      [field.key]: checked,
                    });
                  }}
                />
              )}
            </div>

            {field.type === "select" && field.options && (
              <KrSelect
                value={String(val)}
                onChange={(nextVal) => {
                  pluginRegistry.updatePluginConfig(plugin.id, {
                    [field.key]: nextVal,
                  });
                }}
                options={field.options.map((opt) => ({
                  value: opt.value,
                  label: t(opt.labelKey),
                }))}
              />
            )}

            {field.type === "number" && (
              <Input
                type="number"
                className="h-8 text-xs"
                value={String(val)}
                min={field.min}
                max={field.max}
                step={field.step ?? 1}
                onChange={(ev) => {
                  const parsed = Number(ev.target.value);
                  if (Number.isFinite(parsed)) {
                    pluginRegistry.updatePluginConfig(plugin.id, {
                      [field.key]: parsed,
                    });
                  }
                }}
              />
            )}

            {(field.type === "string" || field.type === "hotkey") && (
              <Input
                type="text"
                className="h-8 text-xs"
                value={String(val)}
                onChange={(ev) => {
                  pluginRegistry.updatePluginConfig(plugin.id, {
                    [field.key]: ev.target.value,
                  });
                }}
              />
            )}

            {field.type === "secret" && (
              <Input
                type="password"
                className="h-8 text-xs"
                autoComplete="off"
                value={String(val)}
                placeholder={t("plugins.secretPlaceholder")}
                onChange={(ev) => {
                  pluginRegistry.updatePluginConfig(plugin.id, {
                    [field.key]: ev.target.value,
                  });
                }}
              />
            )}
          </div>
        );
      })}

      <div className="flex justify-end pt-1">
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="h-7 gap-1.5 text-xs text-muted-foreground"
          onClick={() => pluginRegistry.resetPluginConfig(plugin.id)}
        >
          <RotateCcw className="size-3.5" />
          {t("plugins.resetConfigBtn")}
        </Button>
      </div>
    </div>
  );
}
