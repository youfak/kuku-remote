import { useId } from "react";

export function KukuLogo({ size = 28 }: { size?: number }) {
  const uid = useId().replace(/:/g, "");
  const bgId = `kr_bg_${uid}`;
  const boltId = `kr_bolt_${uid}`;
  return (
    <svg width={size} height={size} viewBox="0 0 512 512" fill="none" aria-hidden="true">
      <defs>
        <linearGradient id={bgId} x1="256" y1="32" x2="256" y2="480" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#27272A" />
          <stop offset="100%" stopColor="#09090B" />
        </linearGradient>
        <linearGradient id={boltId} x1="210" y1="128" x2="380" y2="384" gradientUnits="userSpaceOnUse">
          <stop offset="0%" style={{ stopColor: "var(--brand-logo-1, #3B82F6)" }} />
          <stop offset="50%" style={{ stopColor: "var(--brand-logo-2, #2563EB)" }} />
          <stop offset="100%" style={{ stopColor: "var(--brand-logo-3, #0EA5E9)" }} />
        </linearGradient>
      </defs>
      <rect x="32" y="32" width="448" height="448" rx="104" fill={`url(#${bgId})`} />
      <rect x="34" y="34" width="444" height="444" rx="102" stroke="#FFFFFF" strokeOpacity="0.12" strokeWidth="4" />
      <rect x="148" y="128" width="54" height="256" rx="27" fill="#FFFFFF" />
      <path
        d="M336 132C349 124 365 136 360 151L318 236H366C380 236 387 253 377 263L264 376C252 388 232 376 238 360L278 272H232C218 272 211 255 221 245L336 132Z"
        fill={`url(#${boltId})`}
      />
      <circle cx="368" cy="336" r="18" style={{ fill: "var(--brand-logo-3, #38BDF8)" }} />
    </svg>
  );
}

export const KuKuBotLogo = KukuLogo;

/**
 * Official KuKuVM brand icon:
 * dark squircle + white vertical stem + Android-green `<` chevron + center dot.
 */
export function KukuVmLogo({ size = 28 }: { size?: number }) {
  const uid = useId().replace(/:/g, "");
  const bgId = `kvm_bg_${uid}`;
  const greenId = `kvm_green_${uid}`;
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 512 512"
      fill="none"
      data-device-marker="vm"
      className="shrink-0"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={bgId} x1="256" y1="32" x2="256" y2="480" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#27272A" />
          <stop offset="100%" stopColor="#09090B" />
        </linearGradient>
        <linearGradient id={greenId} x1="150" y1="120" x2="380" y2="390" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#4ADE80" />
          <stop offset="100%" stopColor="#16A34A" />
        </linearGradient>
      </defs>
      <rect x="32" y="32" width="448" height="448" rx="104" fill={`url(#${bgId})`} />
      <rect x="34" y="34" width="444" height="444" rx="102" stroke="#FFFFFF" strokeOpacity="0.12" strokeWidth="4" />
      <rect x="152" y="128" width="54" height="256" rx="27" fill="#FFFFFF" />
      <path
        d="M324 144C335 133 353 133 364 144C375 155 375 173 364 184L284 256L364 328C375 339 375 357 364 368C353 379 335 379 324 368L226 276C214 265 214 247 226 236L324 144Z"
        fill={`url(#${greenId})`}
      />
      <circle cx="356" cy="256" r="22" fill="#4ADE80" />
    </svg>
  );
}

export function MonitorIcon({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="2" y="3" width="20" height="14" rx="2.5" />
      <line x1="8" y1="21" x2="16" y2="21" />
      <line x1="12" y1="17" x2="12" y2="21" />
    </svg>
  );
}

export function MacHostIcon({ size = 24 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="2" y="4" width="20" height="13" rx="2.5" />
      <path d="M8 21h8" />
      <path d="M12 17v4" />
      <circle cx="12" cy="10.5" r="2" />
    </svg>
  );
}

export function ScreenWallIcon({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="3" y="3" width="8" height="7" rx="1.5" />
      <rect x="13" y="3" width="8" height="7" rx="1.5" />
      <rect x="3" y="12" width="8" height="7" rx="1.5" />
      <rect x="13" y="12" width="8" height="7" rx="1.5" />
    </svg>
  );
}

export function AppsLauncherIcon({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="3" y="3" width="7.5" height="7.5" rx="2.2" />
      <rect x="13.5" y="3" width="7.5" height="7.5" rx="2.2" />
      <rect x="3" y="13.5" width="7.5" height="7.5" rx="2.2" />
      <circle cx="17.25" cy="17.25" r="3.75" />
    </svg>
  );
}

export function FolderTransferIcon({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z" />
    </svg>
  );
}

export function SettingsGearIcon({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 0 1 0-4h-.09a1.65 1.65 0 0 0-1.51 1z" />
    </svg>
  );
}

export function UserAvatarIcon({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2" />
      <circle cx="12" cy="7" r="4" />
    </svg>
  );
}

export function ScanConnectIcon({ size = 20 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M4 7V5a2 2 0 0 1 2-2h2" />
      <path d="M20 7V5a2 2 0 0 0-2-2h-2" />
      <path d="M4 17v2a2 2 0 0 0 2 2h2" />
      <path d="M20 17v2a2 2 0 0 1-2 2h-2" />
      <line x1="7" y1="12" x2="17" y2="12" />
    </svg>
  );
}

export function RemoteAssistPlusIcon({ size = 20 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <line x1="12" y1="5" x2="12" y2="19" />
      <line x1="5" y1="12" x2="19" y2="12" />
    </svg>
  );
}

export function GroupFolderIcon({ size = 15 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M3 6.5A2 2 0 0 1 5 4.5h4.2l2 2H19a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-11z" />
      <line x1="9" y1="13" x2="15" y2="13" />
    </svg>
  );
}

export function SearchIcon({ size = 15 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="11" cy="11" r="8" />
      <line x1="21" y1="21" x2="16.65" y2="16.65" />
    </svg>
  );
}

export function PhoneDeviceIcon({ size = 24 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="6" y="2" width="12" height="20" rx="2.5" />
      <line x1="11" y1="18" x2="13" y2="18" />
    </svg>
  );
}

export function DesktopOsIcon({ size = 24 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="3" y="3" width="8" height="8" rx="1" />
      <rect x="13" y="3" width="8" height="8" rx="1" />
      <rect x="3" y="13" width="8" height="8" rx="1" />
      <rect x="13" y="13" width="8" height="8" rx="1" />
    </svg>
  );
}

export function SunIcon({ size = 15 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="4" />
      <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41" />
    </svg>
  );
}

export function MoonIcon({ size = 15 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
    </svg>
  );
}

export function OfflineScreenArt({ size = 48 }: { size?: number }) {
  const width = Math.round(size * 1.625);
  return (
    <svg width={width} height={size} viewBox="0 0 78 48" fill="none" aria-hidden="true">
      <rect x="8" y="4" width="62" height="38" rx="7" stroke="currentColor" strokeOpacity="0.28" strokeWidth="1.6" strokeDasharray="3 3" />
      <rect x="14" y="9" width="50" height="28" rx="4" fill="currentColor" fillOpacity="0.06" />
      <path d="M39 16v6" stroke="currentColor" strokeOpacity="0.65" strokeWidth="2" strokeLinecap="round" />
      <path d="M34.8 18.8a6 6 0 1 0 8.4 0" stroke="currentColor" strokeOpacity="0.65" strokeWidth="2" strokeLinecap="round" />
    </svg>
  );
}

/**
 * UU-style dual extended display / wireless second monitor icon.
 */
export function WirelessSecondDisplayIcon({ size = 18 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.85"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <rect x="2" y="4.5" width="13.5" height="10" rx="2" />
      <path d="M6.5 18h4.5" />
      <path d="M8.75 14.5V18" />
      <rect x="13" y="8.5" width="9" height="11" rx="2" fill="var(--bg-surface, #111827)" />
      <path d="M17.5 12v4" />
      <path d="M15.5 14h4" />
    </svg>
  );
}

/* ============================================================================
 * Vega 1.75px Multi-Part Semantic Icons with Micro-Motion (.ku-ico / .ico-part / .ico-fill)
 * ============================================================================ */

export interface VegaIconProps {
  size?: number;
  className?: string;
}

export function VegaHomeIcon({ size = 17, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="home"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <path
        className="ico-fill"
        d="M4 10.5 12 4l8 6.5V20a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1v-9.5Z"
        fill="currentColor"
      />
      <path
        d="m3 10.5 9-7.5 9 7.5M5 9.2V20a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9.2"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        className="ico-part"
        d="M9.5 21v-6a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v6"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinecap="round"
      />
    </svg>
  );
}

export function VegaConnectIcon({ size = 17, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="connect"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <rect className="ico-fill" x="3" y="4" width="18" height="13" rx="2.2" fill="currentColor" />
      <rect x="3" y="4" width="18" height="13" rx="2.2" stroke="currentColor" strokeWidth="1.75" />
      <path d="M8 21h8M12 17v4" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />
      <path
        className="ico-part"
        d="M12 13.5v-5m0 0-2.4 2.4M12 8.5l2.4 2.4"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function VegaMonitorIcon({ size = 18, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="monitor"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <rect className="ico-fill" x="2.5" y="3.5" width="19" height="13.5" rx="2.3" fill="currentColor" />
      <rect x="2.5" y="3.5" width="19" height="13.5" rx="2.3" stroke="currentColor" strokeWidth="1.75" />
      <path className="ico-part" d="M8 21h8M12 17v4" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />
    </svg>
  );
}

export function VegaManagerIcon({ size = 17, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="manager"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <rect className="ico-fill" x="2.5" y="4" width="16" height="12" rx="2" fill="currentColor" />
      <path
        d="M11 16H4.5A2 2 0 0 1 2.5 14V6a2 2 0 0 1 2-2h13a2 2 0 0 1 2 2v3.5M7 20h4.5M9.5 16v4"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinecap="round"
      />
      <g className="ico-part">
        <circle cx="17.5" cy="16.5" r="2.6" stroke="currentColor" strokeWidth="1.75" />
        <path
          d="M17.5 12.3v1.2M17.5 19.5v1.2M13.3 16.5h1.2M20.5 16.5h1.2"
          stroke="currentColor"
          strokeWidth="1.75"
          strokeLinecap="round"
        />
      </g>
    </svg>
  );
}

export function VegaTransferIcon({ size = 17, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="transfer"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <rect className="ico-fill" x="8" y="3.5" width="12" height="14.5" rx="2" fill="currentColor" />
      <path
        d="M15 18H6.5A2.5 2.5 0 0 1 4 15.5V7"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinecap="round"
      />
      <g className="ico-part">
        <rect x="8" y="3.5" width="12" height="14.5" rx="2" stroke="currentColor" strokeWidth="1.75" />
        <path d="M11.5 9.5h5M11.5 13h3.5" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" />
      </g>
    </svg>
  );
}

export function VegaAppsIcon({ size = 17, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="apps"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <rect className="ico-fill" x="3.5" y="3.5" width="7" height="7" rx="1.8" fill="currentColor" />
      <rect x="3.5" y="3.5" width="7" height="7" rx="1.8" stroke="currentColor" strokeWidth="1.75" />
      <rect x="13.5" y="3.5" width="7" height="7" rx="1.8" stroke="currentColor" strokeWidth="1.75" />
      <rect x="3.5" y="13.5" width="7" height="7" rx="1.8" stroke="currentColor" strokeWidth="1.75" />
      <rect className="ico-part" x="13.5" y="13.5" width="7" height="7" rx="1.8" stroke="currentColor" strokeWidth="1.75" />
    </svg>
  );
}

export function VegaWallIcon({ size = 17, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="wall"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <rect className="ico-fill" x="13" y="4" width="7.5" height="6.8" rx="1.5" fill="currentColor" />
      <rect x="3.5" y="4" width="7.5" height="6.8" rx="1.5" stroke="currentColor" strokeWidth="1.75" />
      <rect className="ico-part" x="13" y="4" width="7.5" height="6.8" rx="1.5" stroke="currentColor" strokeWidth="1.75" />
      <rect x="3.5" y="13.2" width="7.5" height="6.8" rx="1.5" stroke="currentColor" strokeWidth="1.75" />
      <rect x="13" y="13.2" width="7.5" height="6.8" rx="1.5" stroke="currentColor" strokeWidth="1.75" />
    </svg>
  );
}

export function VegaToolboxIcon({ size = 17, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="toolbox"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <path
        className="ico-fill"
        d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.1-3.1a5.5 5.5 0 0 1-7.2 7.2l-6.4 6.4a2 2 0 0 1-2.8-2.8l6.4-6.4a5.5 5.5 0 0 1 7.2-7.2l-3.3 2.9Z"
        fill="currentColor"
      />
      <path
        className="ico-part"
        d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.1-3.1a5.5 5.5 0 0 1-7.2 7.2l-6.4 6.4a2 2 0 0 1-2.8-2.8l6.4-6.4a5.5 5.5 0 0 1 7.2-7.2l-3.3 2.9Z"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function VegaPluginsIcon({ size = 17, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="plugins"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <path
        className="ico-fill"
        d="M13 4a2 2 0 0 1 2 2v1h2.5A1.5 1.5 0 0 1 19 8.5V11h1a2 2 0 1 1 0 4h-1v2.5a1.5 1.5 0 0 1-1.5 1.5H6.5A1.5 1.5 0 0 1 5 17.5V8.5A1.5 1.5 0 0 1 6.5 7H11V6a2 2 0 0 1 2-2Z"
        fill="currentColor"
      />
      <path
        className="ico-part"
        d="M13 4a2 2 0 0 1 2 2v1h2.5A1.5 1.5 0 0 1 19 8.5V11h1a2 2 0 1 1 0 4h-1v2.5a1.5 1.5 0 0 1-1.5 1.5H6.5A1.5 1.5 0 0 1 5 17.5v-3h1.5a1.8 1.8 0 1 0 0-3.6H5V8.5A1.5 1.5 0 0 1 6.5 7H11V6a2 2 0 0 1 2-2Z"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function VegaSettingsIcon({ size = 17, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="settings"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <path d="M4 7h9.5M18.5 7H20M4 17h3.5M12.5 17H20" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />
      <circle className="ico-part" cx="16" cy="7" r="2.3" fill="var(--sidebar, var(--card))" stroke="currentColor" strokeWidth="1.75" />
      <circle className="ico-part-alt" cx="10" cy="17" r="2.3" fill="var(--sidebar, var(--card))" stroke="currentColor" strokeWidth="1.75" />
    </svg>
  );
}

export function VegaFolderIcon({ size = 18, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="folder"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <path
        className="ico-fill"
        d="M3.5 7.5A2 2 0 0 1 5.5 5.5h4l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2v-10Z"
        fill="currentColor"
      />
      <path
        className="ico-part"
        d="M3.5 7.5A2 2 0 0 1 5.5 5.5h4l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2v-10Z"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function VegaMeIcon({ size = 18, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="me"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <circle className="ico-fill" cx="12" cy="8" r="3.8" fill="currentColor" />
      <circle className="ico-part" cx="12" cy="8" r="3.8" stroke="currentColor" strokeWidth="1.75" />
      <path d="M5 19.8a7.2 7.2 0 0 1 14 0" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />
    </svg>
  );
}

export function VegaTrashIcon({ size = 15, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="trash"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <path
        className="ico-part"
        d="M4.5 7h15M9.5 7V4.8a1.3 1.3 0 0 1 1.3-1.3h2.4a1.3 1.3 0 0 1 1.3 1.3V7"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="m17.3 7-.8 11.5a2 2 0 0 1-2 1.8H9.5a2 2 0 0 1-2-1.8L6.7 7M10 11v5M14 11v5"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function VegaDisconnectIcon({ size = 15, className }: VegaIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      data-ico="disconnect"
      className={className ? `ku-ico ${className}` : "ku-ico"}
      aria-hidden="true"
    >
      <path
        className="ico-part"
        d="m19 5-4.5 4.5M15 6l3 3-2.2 2.2a3.5 3.5 0 0 1-5 0l-.5-.5a3.5 3.5 0 0 1 0-5L12.5 3.5 15 6Z"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="m5 19 4.5-4.5M9 18l-3-3 2.2-2.2a3.5 3.5 0 0 1 5 0l.5.5a3.5 3.5 0 0 1 0 5L11.5 20.5 9 18Z"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}
