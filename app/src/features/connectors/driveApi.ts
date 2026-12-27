/** Tauri commands of the Google Drive connector (`connectors/drive.rs`). */
import { invoke } from '@tauri-apps/api/core';
import { VIEW_CACHE_KEYS } from '../../lib/viewCache';
import { useConnectorStatus, type StatusSource } from './useConnectorStatus';
import { DRIVE_STATUS_EVENT, type Choice, type DriveStatus, type Place, type Places } from './driveModel';

const SOURCE: StatusSource = {
  cache: VIEW_CACHE_KEYS.driveStatus,
  read: () => invoke<DriveStatus>('drive_status'),
  event: DRIVE_STATUS_EVENT,
};

export const useDriveStatus = () => useConnectorStatus<DriveStatus>(SOURCE);

export const driveApi = {
  /** Opens Google's page in the browser. The page has said what is read before this. */
  signIn: () => invoke<DriveStatus>('drive_sign_in'),
  cancelSignIn: () => invoke<DriveStatus>('drive_sign_in_cancel'),
  places: () => invoke<Places>('drive_places'),
  folders: (place: Place) => invoke<Place[]>('drive_folders', { place }),
  choose: (choice: Choice) => invoke<DriveStatus>('drive_choose', { choice }),
  /** `now`: the person asked; otherwise only when the last look is old. */
  sync: (now: boolean) => invoke<DriveStatus>('drive_sync', { now }),
  disconnect: () => invoke<DriveStatus>('drive_disconnect'),
  open: (source: string) => invoke<void>('drive_open', { source }),
};
