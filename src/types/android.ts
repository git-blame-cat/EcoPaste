export type AndroidMode = "basic" | "full";
export type AndroidRootStatus = "authorized" | "unavailable" | "unknown";

export interface AndroidPermissionsStatus {
  overlayGranted: boolean;
  notificationGranted: boolean;
  batteryIgnored: boolean;
  storageGranted: boolean;
  rootStatus: AndroidRootStatus;
  overlayServiceRunning: boolean;
  clipboardMonitorRunning: boolean;
  gestureMonitorRunning: boolean;
  foregroundCaptureRunning: boolean;
  mode: AndroidMode;
  modeSelected: boolean;
}

export interface AndroidRootResult {
  success: boolean;
  rootStatus: AndroidRootStatus;
  message: string;
}

export interface AndroidModeResult {
  success: boolean;
  mode: AndroidMode;
  message: string;
}
