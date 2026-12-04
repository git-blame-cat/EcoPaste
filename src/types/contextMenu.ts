import type { ClipboardAction } from "./clipboard";

export interface ContextSubmenuAnchor {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface ContextSubmenuGroupInput {
  checked: boolean;
  id: string;
  label: string;
}

export interface ContextMenuItemPayload {
  action: ClipboardAction;
  label: string;
  accelerator: string | null;
  groups?: ContextSubmenuGroupInput[];
}

export interface ContextMenuShowPayload {
  itemId: string;
  isFavorite: boolean;
  isPinned: boolean;
  groups: Array<Array<ContextMenuItemPayload>>;
}

export interface ShowContextSubmenuInput {
  action: ClipboardAction;
  anchor: ContextSubmenuAnchor;
  groups: ContextSubmenuGroupInput[];
  itemId: string;
}
