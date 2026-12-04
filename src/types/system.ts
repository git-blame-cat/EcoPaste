export interface UpdateMetadata {
  currentVersion: string;
  version: string;
  date: string | null;
  body: string | null;
  target: string;
  downloadUrl: string;
  downloaded: boolean;
}

export interface AppUpdateStatus {
  currentVersion: string;
  update: UpdateMetadata | null;
}

export interface AdminLaunchStatus {
  configured: boolean;
  runningAsAdmin: boolean;
  taskReady: boolean;
}

export interface UpdateDownloadProgress {
  downloaded: number;
  total: number | null;
  progress: number | null;
}

export interface OnboardingLegacyDataDetection {
  found: boolean;
  favoriteItemCount: number;
  importableDatabase: string | null;
  importableItemCount: number;
  normalItemCount: number;
  databaseFiles: string[];
  checkedAt: string;
  path: string | null;
  scanMessages: string[];
}

export type LegacyImportSelection = "normal" | "favorite";

export interface OnboardingLegacyImportResult {
  importedAt: string;
  importedFavorite: number;
  importedNormal: number;
  imported: number;
  selectedTypes: LegacyImportSelection[];
  skipped: number;
}
