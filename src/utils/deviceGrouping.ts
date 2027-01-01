export interface DeviceSortMeta {
  online: boolean;
  hostDisabled?: boolean;
  connected?: boolean;
  favorite?: boolean;
  lastSeenMs?: number;
  title?: string;
}

/**
 * Deterministic comparator placing online active devices first, then online paused,
 * then offline devices (most recently seen first), with connected/favorite/title tie-breakers.
 */
export function compareDevicePriority(a: DeviceSortMeta, b: DeviceSortMeta): number {
  const rank = (m: DeviceSortMeta): number => {
    if (m.online && !m.hostDisabled) return 0;
    if (m.online && m.hostDisabled) return 1;
    return 2;
  };
  const ra = rank(a);
  const rb = rank(b);
  if (ra !== rb) return ra - rb;

  if (ra < 2) {
    const ca = a.connected ? 0 : 1;
    const cb = b.connected ? 0 : 1;
    if (ca !== cb) return ca - cb;
  }

  const fa = a.favorite ? 0 : 1;
  const fb = b.favorite ? 0 : 1;
  if (fa !== fb) return fa - fb;

  if (ra === 2) {
    const la = a.lastSeenMs ?? 0;
    const lb = b.lastSeenMs ?? 0;
    if (la !== lb) return lb - la;
  }

  const ta = (a.title ?? "").trim().toLowerCase();
  const tb = (b.title ?? "").trim().toLowerCase();
  return ta.localeCompare(tb);
}

/**
 * Returns a new array sorted by {@link compareDevicePriority}.
 */
export function sortDevicesByPriority<T>(
  items: readonly T[],
  getMeta: (item: T) => DeviceSortMeta
): T[] {
  return [...items].sort((a, b) => compareDevicePriority(getMeta(a), getMeta(b)));
}

/**
 * Splits items into sorted `online` and `offline` buckets for per-group rendering.
 */
export function partitionOnlineOffline<T>(
  items: readonly T[],
  getMeta: (item: T) => DeviceSortMeta
): { online: T[]; offline: T[] } {
  const sorted = sortDevicesByPriority(items, getMeta);
  const online: T[] = [];
  const offline: T[] = [];
  for (const item of sorted) {
    if (getMeta(item).online) {
      online.push(item);
    } else {
      offline.push(item);
    }
  }
  return { online, offline };
}

export interface SidebarCustomGroupDef {
  id: string;
  name: string;
}

export interface SidebarCustomGroupBucket<TItem> {
  group: SidebarCustomGroupDef;
  items: TItem[];
}

export interface SidebarCustomGroupPartition<TMy, TVm, TBookmark, TManager> {
  customGroupBuckets: SidebarCustomGroupBucket<TManager>[];
  ungroupedMyDevices: TMy[];
  ungroupedVmDevices: TVm[];
  ungroupedBookmarkItems: TBookmark[];
  mySectionDeviceCount: number;
  showUngroupedSubfolder: boolean;
}

/**
 * Partitions desktop sidebar devices across user-defined custom groups and ungrouped
 * buckets so that devices assigned to any active custom group are never rendered twice
 * in the outer "My Devices", "Virtual Devices", or "Recent / Saved" sections.
 */
export function partitionSidebarCustomGroups<TMy, TVm, TBookmark, TManager>(params: {
  customGroups: readonly SidebarCustomGroupDef[];
  myDevices: readonly TMy[];
  vmDevices: readonly TVm[];
  bookmarkItems: readonly TBookmark[];
  managerItems: readonly TManager[];
  getDeviceId: (item: TMy | TVm | TBookmark | TManager) => string;
  isDeviceInGroup: (deviceId: string, groupId: string) => boolean;
  hasSearchQuery?: boolean;
}): SidebarCustomGroupPartition<TMy, TVm, TBookmark, TManager> {
  const {
    customGroups,
    myDevices,
    vmDevices,
    bookmarkItems,
    managerItems,
    getDeviceId,
    isDeviceInGroup,
    hasSearchQuery = false,
  } = params;

  if (customGroups.length === 0) {
    return {
      customGroupBuckets: [],
      ungroupedMyDevices: [...myDevices],
      ungroupedVmDevices: [...vmDevices],
      ungroupedBookmarkItems: [...bookmarkItems],
      mySectionDeviceCount: myDevices.length,
      showUngroupedSubfolder: false,
    };
  }

  const assignedDeviceIds = new Set<string>();
  const allBuckets: SidebarCustomGroupBucket<TManager>[] = customGroups.map((group) => {
    const items = managerItems.filter((item) => isDeviceInGroup(getDeviceId(item), group.id));
    for (const item of items) {
      assignedDeviceIds.add(getDeviceId(item));
    }
    return { group, items };
  });

  const customGroupBuckets = hasSearchQuery
    ? allBuckets.filter((bucket) => bucket.items.length > 0)
    : allBuckets;

  const ungroupedMyDevices = myDevices.filter(
    (item) => !assignedDeviceIds.has(getDeviceId(item))
  );
  const ungroupedVmDevices = vmDevices.filter(
    (item) => !assignedDeviceIds.has(getDeviceId(item))
  );
  const ungroupedBookmarkItems = bookmarkItems.filter(
    (item) => !assignedDeviceIds.has(getDeviceId(item))
  );

  const mySectionUniqueIds = new Set<string>();
  for (const bucket of customGroupBuckets) {
    for (const item of bucket.items) {
      mySectionUniqueIds.add(getDeviceId(item));
    }
  }
  for (const item of ungroupedMyDevices) {
    mySectionUniqueIds.add(getDeviceId(item));
  }

  return {
    customGroupBuckets,
    ungroupedMyDevices,
    ungroupedVmDevices,
    ungroupedBookmarkItems,
    mySectionDeviceCount: mySectionUniqueIds.size,
    showUngroupedSubfolder: ungroupedMyDevices.length > 0 && customGroupBuckets.length > 0,
  };
}

export interface DashboardCustomGroupBucket<TVm, TDesktop, TPhone, TDiscovered, TBookmark> {
  group: SidebarCustomGroupDef;
  vmEntries: TVm[];
  desktopEntries: TDesktop[];
  phoneEntries: TPhone[];
  discoveredEntries: TDiscovered[];
  bookmarkEntries: TBookmark[];
  totalCount: number;
}

export interface DashboardCustomGroupPartition<TVm, TDesktop, TPhone, TDiscovered, TBookmark> {
  customGroupBuckets: DashboardCustomGroupBucket<TVm, TDesktop, TPhone, TDiscovered, TBookmark>[];
  ungroupedVmEntries: TVm[];
  ungroupedDesktopEntries: TDesktop[];
  ungroupedPhoneEntries: TPhone[];
  ungroupedDiscoveredEntries: TDiscovered[];
  ungroupedBookmarkEntries: TBookmark[];
  ungroupedTotalCount: number;
  showUngroupedSection: boolean;
}

/**
 * Partitions mobile / dashboard "All Devices" items across user-defined custom groups and
 * ungrouped buckets so custom groups appear inline as collapsible sections (matching the
 * desktop sidebar hierarchy) and grouped devices are never duplicated in the ungrouped list.
 */
export function partitionDashboardCustomGroups<TVm, TDesktop, TPhone, TDiscovered, TBookmark>(params: {
  customGroups: readonly SidebarCustomGroupDef[];
  vmEntries: readonly TVm[];
  desktopEntries: readonly TDesktop[];
  phoneEntries: readonly TPhone[];
  discoveredEntries: readonly TDiscovered[];
  bookmarkEntries: readonly TBookmark[];
  getVmId: (item: TVm) => string;
  getDesktopId: (item: TDesktop) => string;
  getPhoneId: (item: TPhone) => string;
  getDiscoveredId: (item: TDiscovered) => string;
  getBookmarkId: (item: TBookmark) => string;
  isDeviceInGroup: (deviceId: string, groupId: string) => boolean;
  hasSearchQuery?: boolean;
}): DashboardCustomGroupPartition<TVm, TDesktop, TPhone, TDiscovered, TBookmark> {
  const {
    customGroups,
    vmEntries,
    desktopEntries,
    phoneEntries,
    discoveredEntries,
    bookmarkEntries,
    getVmId,
    getDesktopId,
    getPhoneId,
    getDiscoveredId,
    getBookmarkId,
    isDeviceInGroup,
    hasSearchQuery = false,
  } = params;

  if (customGroups.length === 0) {
    const ungroupedTotalCount =
      vmEntries.length +
      desktopEntries.length +
      phoneEntries.length +
      discoveredEntries.length +
      bookmarkEntries.length;
    return {
      customGroupBuckets: [],
      ungroupedVmEntries: [...vmEntries],
      ungroupedDesktopEntries: [...desktopEntries],
      ungroupedPhoneEntries: [...phoneEntries],
      ungroupedDiscoveredEntries: [...discoveredEntries],
      ungroupedBookmarkEntries: [...bookmarkEntries],
      ungroupedTotalCount,
      showUngroupedSection: false,
    };
  }

  const assignedDeviceIds = new Set<string>();
  const allBuckets: DashboardCustomGroupBucket<TVm, TDesktop, TPhone, TDiscovered, TBookmark>[] =
    customGroups.map((group) => {
      const grpVm = vmEntries.filter((item) => isDeviceInGroup(getVmId(item), group.id));
      const grpDesktop = desktopEntries.filter((item) =>
        isDeviceInGroup(getDesktopId(item), group.id)
      );
      const grpPhone = phoneEntries.filter((item) => isDeviceInGroup(getPhoneId(item), group.id));
      const grpDiscovered = discoveredEntries.filter((item) =>
        isDeviceInGroup(getDiscoveredId(item), group.id)
      );
      const grpBookmark = bookmarkEntries.filter((item) =>
        isDeviceInGroup(getBookmarkId(item), group.id)
      );
      for (const item of grpVm) assignedDeviceIds.add(getVmId(item));
      for (const item of grpDesktop) assignedDeviceIds.add(getDesktopId(item));
      for (const item of grpPhone) assignedDeviceIds.add(getPhoneId(item));
      for (const item of grpDiscovered) assignedDeviceIds.add(getDiscoveredId(item));
      for (const item of grpBookmark) assignedDeviceIds.add(getBookmarkId(item));
      return {
        group,
        vmEntries: grpVm,
        desktopEntries: grpDesktop,
        phoneEntries: grpPhone,
        discoveredEntries: grpDiscovered,
        bookmarkEntries: grpBookmark,
        totalCount:
          grpVm.length +
          grpDesktop.length +
          grpPhone.length +
          grpDiscovered.length +
          grpBookmark.length,
      };
    });

  const customGroupBuckets = hasSearchQuery
    ? allBuckets.filter((bucket) => bucket.totalCount > 0)
    : allBuckets;

  const ungroupedVmEntries = vmEntries.filter((item) => !assignedDeviceIds.has(getVmId(item)));
  const ungroupedDesktopEntries = desktopEntries.filter(
    (item) => !assignedDeviceIds.has(getDesktopId(item))
  );
  const ungroupedPhoneEntries = phoneEntries.filter(
    (item) => !assignedDeviceIds.has(getPhoneId(item))
  );
  const ungroupedDiscoveredEntries = discoveredEntries.filter(
    (item) => !assignedDeviceIds.has(getDiscoveredId(item))
  );
  const ungroupedBookmarkEntries = bookmarkEntries.filter(
    (item) => !assignedDeviceIds.has(getBookmarkId(item))
  );

  const ungroupedTotalCount =
    ungroupedVmEntries.length +
    ungroupedDesktopEntries.length +
    ungroupedPhoneEntries.length +
    ungroupedDiscoveredEntries.length +
    ungroupedBookmarkEntries.length;

  return {
    customGroupBuckets,
    ungroupedVmEntries,
    ungroupedDesktopEntries,
    ungroupedPhoneEntries,
    ungroupedDiscoveredEntries,
    ungroupedBookmarkEntries,
    ungroupedTotalCount,
    showUngroupedSection: ungroupedTotalCount > 0 && customGroupBuckets.length > 0,
  };
}
