import { markerLabels, type DeviceMarker } from "../utils/deviceMarker";
import { KukuVmLogo } from "./Icons";

/** One monochrome drawing for both small badges and the illustrated preview. */
export function DeviceSymbol({ marker }: { marker: DeviceMarker }) {
  switch (marker) {
    case "windows":
      return <g fill="currentColor">
        <rect x="2" y="2" width="9" height="9"/><rect x="13" y="2" width="9" height="9"/>
        <rect x="2" y="13" width="9" height="9"/><rect x="13" y="13" width="9" height="9"/>
      </g>;
    case "macos":
      return <path fill="currentColor" d="M18 12.2a5 5 0 0 1 2.4-4.1c-2.6-3.9-6.1-2-8-1.5-2.2-.5-5.8-2.7-8.3 1.5-3.3 5.4 2.3 13.9 4.8 13.9 1.4 0 2-.8 3.5-.8 1.7 0 2.3.8 3.6.8 2 0 4.2-3.6 4.8-5.5a4.7 4.7 0 0 1-2.8-4.3zM12 5.5c2.8 0 5.1-2.1 5-5-2.3.1-5.2 2.1-5 5z"/>;
    case "linux":
      return <path d="m3.5 5.5 6.5 6.5-6.5 6.5M12 18.5h8.5" stroke="currentColor"
        strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round"/>;
    case "server":
      return <g stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
        <rect x="2.5" y="4" width="19" height="16" rx="3"/>
        <path d="m7 9 3 3-3 3m6 0h4"/>
      </g>;
    case "android":
      return <g stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
        <path d="M2 17a10 10 0 0 1 20 0H2Zm5-9L4.8 4.5M17 8l2.2-3.5"/>
        <path d="M8 12.5h.01M16 12.5h.01" strokeWidth="2.4"/>
      </g>;
    case "ios":
    case "ipados": {
      const w = marker === "ios" ? 12 : 17;
      return <g stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
        <rect x={12 - w / 2} y="2" width={w} height="20" rx="3.4"/>
        {marker === "ios" && <path d="M10.5 5h3"/>}
        <path d="M10 19h4"/>
      </g>;
    }
    case "harmony":
    case "harmonyPhone":
    case "harmonyDesktop":
      return <g stroke="currentColor" strokeWidth="2.3" strokeLinecap="round">
        <circle cx="12" cy="9.5" r="6.7"/><path d="M5.6 20.1h12.8"/>
      </g>;
    case "chrome":
      return <g stroke="currentColor" strokeWidth="1.9" strokeLinejoin="round">
        <circle cx="12" cy="12" r="9.8"/><circle cx="12" cy="12" r="4.2"/>
        <path d="M12 7.8h8.8M8.4 14.1 4 6.4m11.6 7.7-4.4 7.6"/>
      </g>;
    case "firefox":
      return <path stroke="currentColor" strokeWidth="1.75" strokeLinejoin="round" strokeLinecap="round"
        d="M6.6 8C8 5.4 10.2 4.4 12 4c-1.2 1.5-1.4 3.3-.9 4.3L14 10l-3.4 2c-1.6-.5-2.6.7-2 2.2 1 2.3 5.3 3.3 7.5.3 2.8-3.9-2.6-7.8-1.3-12.7 1.6 3.7 7 4.6 7 10.9a9.8 9.8 0 1 1-18.2-5L5.1 5z"/>;
    case "safari":
      return <g stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round">
        <circle cx="12" cy="12" r="9.9"/>
        <path d="m6.8 17.2 3.1-7.3 7.3-3.1-3.1 7.3Z"/>
        <path d="m9.9 9.9 4.2 4.2"/>
      </g>;
    case "edge":
      return <path stroke="currentColor" strokeWidth="1.85" strokeLinecap="round" strokeLinejoin="round"
        d="M2.3 11.2a9.8 9.8 0 0 1 19.5.1c0 4-5.1 4.5-7.1 2.4 2.4-.2 2.6-4.8-1.6-5.1-3.4-.3-5.5 4.4-2.7 7.1 2.2 2.2 7.1 2.6 10.1.6a9.6 9.6 0 0 1-17.9-1.8c.1-3.2 4-7.7 9.6-5.9"/>;
    case "web":
      return <g stroke="currentColor" strokeWidth="1.8">
        <circle cx="12" cy="12" r="9.7"/><ellipse cx="12" cy="12" rx="4.3" ry="9.7"/>
        <path d="M2.3 12h19.4"/>
      </g>;
    case "vm":
      return (
        <g fill="currentColor">
          <rect x="5" y="4" width="3.35" height="16" rx="1.68" />
          <path d="M15.75 5c.69-.69 1.81-.69 2.5 0s.69 1.81 0 2.5L13.25 12l5 4.5c.69.69.69 1.81 0 2.5s-1.81.69-2.5 0l-6.13-5.75c-.75-.69-.75-1.81 0-2.5L15.75 5Z" />
          <circle cx="17.75" cy="12" r="1.38" />
        </g>
      );
    case "unknown":
      return <g stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
        <path d="M10 17H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h13a2 2 0 0 1 2 2v1M8 17v3M5.5 20h5"/>
        <rect x="13.5" y="10" width="8" height="11" rx="1.8"/>
      </g>;
  }
}

export function DeviceGlyph({ marker, size = 20 }: { marker: DeviceMarker; size?: number }) {
  if (marker === "vm") return <KukuVmLogo size={size}/>;
  return (
    <svg className="size-auto" style={{ width: size, height: size }} viewBox="0 0 24 24"
      data-device-marker={marker} aria-hidden="true" focusable="false" fill="none">
      <DeviceSymbol marker={marker}/>
    </svg>
  );
}

export function DeviceBadge({ marker, size = 32 }: { marker: DeviceMarker; size?: number }) {
  if (marker === "vm") {
    return (
      <span className="inline-flex shrink-0 items-center justify-center" title={markerLabels.vm}>
        <KukuVmLogo size={size}/>
      </span>
    );
  }
  return (
    <span className="inline-flex shrink-0 items-center justify-center bg-muted text-foreground"
      style={{ width: size, height: size, borderRadius: Math.round(size / 4) }}
      title={marker === "unknown" ? undefined : markerLabels[marker]}>
      <DeviceGlyph marker={marker} size={Math.round(size * .64)}/>
    </span>
  );
}
