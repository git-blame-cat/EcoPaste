import { useDebounceFn, useEventListener, useMount } from "ahooks";
import type { MenuProps } from "antd";
import type { ChangeEvent } from "react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useSnapshot } from "valtio";
import {
  clearClipboardItems,
  createClipboardGroup,
  deleteClipboardGroup,
  showWindow,
  updateClipboardGroup,
} from "@/commands";
import type {
  AppDropdownProps,
  DropdownMenuItems,
} from "@/components/Dropdown";
import { TAURI_EVENT } from "@/constants/events";
import {
  CLIPBOARD_FOCUS_SEARCH_EVENT,
  CLIPBOARD_TYPE_TO_SEARCH_EVENT,
} from "@/constants/keyboard";
import { WINDOW_LABEL } from "@/constants/windows";
import { useSyncTransferActivity } from "@/hooks/useSyncTransferActivity";
import { useTauriListen } from "@/hooks/useTauriListen";
import { router } from "@/router";
import { openAndroidPermissionsModal } from "@/stores/android";
import {
  clipboardPinState,
  syncClipboardWindowPinned,
  toggleClipboardWindowPinned,
} from "@/stores/clipboardPin";
import { clipboardViewState } from "@/stores/clipboardView";
import { settingsState } from "@/stores/settings";
import type {
  ClipboardGroupInput,
  ClipboardGroupRecord,
} from "@/types/clipboard";
import { getModalApi } from "@/utils/feedback";
import { isAndroid, isMobile } from "@/utils/is";
import { formatShortcutDisplay } from "@/utils/shortcut";
import { listClipboardGroupsShared } from "../../dataRequests";

interface WindowVisibilityPayload {
  label: string;
  visible: boolean;
}

interface SearchHandoffPayload {
  sessionId: number;
}

type HeaderMoreMenuKey = "clear" | "preference" | "android_permissions" | "pin";

export const MORE_ACTION_TRIGGER: AppDropdownProps["trigger"] = ["click"];
const PREFERENCE_SHORTCUT = formatShortcutDisplay("CmdOrCtrl+,", " ");
const PIN_WINDOW_SHORTCUT = formatShortcutDisplay("CmdOrCtrl+P", " ");

/** 管理剪贴板顶部栏的搜索状态、分组列表、更多菜单与显隐重置。 */
export function useHeaderController() {
  useSyncTransferActivity();
  const { t } = useTranslation(["clipboard", "common"]);
  const settings = useSnapshot(settingsState);
  const snapshot = useSnapshot(clipboardViewState);
  const { isPinned } = useSnapshot(clipboardPinState);

  const [searchOpen, setSearchOpen] = useState(false);
  const [customGroups, setCustomGroups] = useState<ClipboardGroupRecord[]>([]);
  const [popoverOpen, setPopoverOpen] = useState(false);
  const [popoverGroup, setPopoverGroup] = useState<ClipboardGroupRecord | null>(
    null,
  );
  const [popoverMode, setPopoverMode] = useState<"create" | "edit">("create");
  const [searchBlurToken, setSearchBlurToken] = useState(0);
  const [searchClearToken, setSearchClearToken] = useState(0);
  const [searchFocusCursor, setSearchFocusCursor] = useState<"auto" | "end">(
    "auto",
  );
  const [searchFocusToken, setSearchFocusToken] = useState(0);
  const [searchHandoffSessionId, setSearchHandoffSessionId] = useState<
    number | null
  >(null);
  const [searchValue, setSearchValue] = useState("");

  const { category, groupId, range } = snapshot;

  const loadGroups = async () => {
    const groups = await listClipboardGroupsShared();
    setCustomGroups(
      (groups || []).filter((group) => {
        return !group.isHidden;
      }),
    );
  };

  useMount(() => {
    void loadGroups();
    void syncClipboardWindowPinned();
  });

  useTauriListen(TAURI_EVENT.CLIPBOARD_GROUPS_UPDATED, () => {
    void loadGroups();
  });

  const handleOpenPreference = () => {
    if (isAndroid) {
      void router.navigate("/preference");
      return Promise.resolve();
    }
    return showWindow(WINDOW_LABEL.PREFERENCE);
  };

  const handleClearClipboardItems = async () => {
    await clearClipboardItems();
  };

  const handleMoreMenuClick: MenuProps["onClick"] = async (info) => {
    const key = info.key as HeaderMoreMenuKey;
    if (key === "pin") {
      void toggleClipboardWindowPinned();
      return;
    }
    if (key === "clear") {
      await handleClearClipboardItems();
      return;
    }
    if (key === "android_permissions") {
      openAndroidPermissionsModal();
      return;
    }
    await handleOpenPreference();
  };

  const { cancel: cancelKeywordChange, run: debouncedSetKeyword } =
    useDebounceFn(
      (val: string) => {
        clipboardViewState.keyword = val;
      },
      { wait: 200 },
    );

  const handleKeywordChange = (event: ChangeEvent<HTMLInputElement>) => {
    const val = event.target.value;
    setSearchValue(val);
    debouncedSetKeyword(val.trim());
  };

  const clearSearch = () => {
    cancelKeywordChange();
    setSearchValue("");
    clipboardViewState.keyword = "";
    setSearchClearToken((current) => {
      return current + 1;
    });
  };

  const blurSearch = () => {
    setSearchBlurToken((current) => {
      return current + 1;
    });
  };

  const focusSearch = () => {
    setSearchOpen(true);
    setSearchFocusCursor("auto");
    setSearchFocusToken((current) => {
      return current + 1;
    });
  };

  const handleFocusSearch = () => {
    setSearchOpen(true);
    setSearchFocusCursor("end");
    setSearchFocusToken((current) => {
      return current + 1;
    });
  };

  const handleTypeToSearch = (event: Event) => {
    const activeEl = document.activeElement;
    if (
      activeEl &&
      (activeEl.tagName === "INPUT" ||
        activeEl.tagName === "TEXTAREA" ||
        (activeEl as HTMLElement).isContentEditable)
    ) {
      return;
    }

    const customEvent = event as CustomEvent<{ key?: string }>;
    const key = customEvent.detail?.key;
    if (!key) return;

    setSearchOpen(true);
    setSearchValue((prev) => {
      const next = prev ? prev + key : key;
      debouncedSetKeyword(next.trim());
      return next;
    });
    setSearchFocusCursor("end");
    setSearchFocusToken((current) => {
      return current + 1;
    });
  };

  useEventListener(CLIPBOARD_FOCUS_SEARCH_EVENT, handleFocusSearch);
  useEventListener(CLIPBOARD_TYPE_TO_SEARCH_EVENT, handleTypeToSearch);

  useTauriListen<WindowVisibilityPayload>(
    TAURI_EVENT.WINDOW_VISIBILITY,
    (event) => {
      const { label, visible } = event.payload;
      if (label !== WINDOW_LABEL.CLIPBOARD) return;

      if (!visible) {
        blurSearch();
        if (settings.clipboard.search.clearOnHide) {
          clearSearch();
          setSearchOpen(false);
        }
        return;
      }

      if (settings.clipboard.search.clearOnHide) {
        clearSearch();
      }

      if (settings.clipboard.search.defaultFocus) {
        focusSearch();
      }
    },
  );

  useTauriListen<SearchHandoffPayload>(
    TAURI_EVENT.KEYBOARD_SEARCH_HANDOFF,
    (event) => {
      setSearchOpen(true);
      setSearchFocusCursor("end");
      setSearchHandoffSessionId(event.payload.sessionId);
      setSearchFocusToken((current) => {
        return current + 1;
      });
    },
  );

  const selectAllHistory = () => {
    clipboardViewState.range = "all";
    clipboardViewState.groupId = null;
    clipboardViewState.category = null;
  };

  const selectFavoriteHistory = () => {
    clipboardViewState.range = "favorite";
    clipboardViewState.groupId = null;
    clipboardViewState.category = null;
  };

  const selectCustomGroup = (id: string) => {
    clipboardViewState.range = "all";
    clipboardViewState.groupId = id;
    clipboardViewState.category = null;
  };

  const handleOpenCreateGroup = () => {
    setPopoverGroup(null);
    setPopoverMode("create");
    setPopoverOpen(true);
  };

  const handleEditGroup = (group: ClipboardGroupRecord) => {
    setPopoverGroup(group);
    setPopoverMode("edit");
    setPopoverOpen(true);
  };

  const handleDeleteGroup = (group: ClipboardGroupRecord) => {
    getModalApi().confirm({
      centered: true,
      content: t("groups.deleteConfirmContent", {
        defaultValue:
          "删除画板后，画板内的剪贴板记录不会被删除，将保留在全部历史中。",
      }),
      okButtonProps: { danger: true },
      okText: t("common:confirm.delete", { defaultValue: "删除" }),
      onOk: async () => {
        await deleteClipboardGroup(group.id);
        if (clipboardViewState.groupId === group.id) {
          selectAllHistory();
        }
        await loadGroups();
      },
      title: t("groups.deleteConfirmTitle", {
        defaultValue: `确定删除画板「${group.name}」吗？`,
        name: group.name,
      }),
    });
  };

  const handleGroupPopoverSubmit = async (input: ClipboardGroupInput) => {
    if (popoverMode === "edit" && popoverGroup) {
      await updateClipboardGroup(popoverGroup.id, input);
    } else {
      await createClipboardGroup(input);
    }
    setPopoverOpen(false);
    setPopoverGroup(null);
    await loadGroups();
  };

  const closePopover = () => {
    setPopoverOpen(false);
    setPopoverGroup(null);
  };

  const closeSearchBar = () => {
    clearSearch();
    setSearchOpen(false);
  };

  const moreMenuItems: DropdownMenuItems = [
    ...(!isMobile()
      ? [
          {
            extra: PIN_WINDOW_SHORTCUT,
            icon: isPinned ? "i-lucide:pin-off" : "i-lucide:pin rotate-45",
            key: "pin",
            label: isPinned ? t("header.unpin") : t("header.pin"),
          },
        ]
      : []),
    ...(isAndroid
      ? [
          {
            icon: "i-lucide:smartphone",
            key: "android_permissions",
            label: t("common:androidPermissions.title"),
          },
        ]
      : []),
    {
      extra: PREFERENCE_SHORTCUT,
      icon: "i-lucide:settings",
      key: "preference",
      label: t("header.openPreference"),
    },
    {
      danger: true,
      icon: "i-lucide:trash-2",
      key: "clear",
      label: t("header.clearRecords"),
    },
  ];

  return {
    category,
    closePopover,
    closeSearchBar,
    customGroups,
    focusSearch,
    groupId,
    handleClearClipboardItems,
    handleDeleteGroup,
    handleEditGroup,
    handleGroupPopoverSubmit,
    handleKeywordChange,
    handleMoreMenuClick,
    handleOpenCreateGroup,
    isAllActive: range === "all" && groupId === null,
    isFavoriteActive: range === "favorite" && groupId === null,
    isPinned,
    moreMenuItems,
    popoverGroup,
    popoverMode,
    popoverOpen,
    range,
    searchBlurToken,
    searchClearToken,
    searchFocusCursor,
    searchFocusToken,
    searchHandoffSessionId,
    searchOpen,
    searchValue,
    selectAllHistory,
    selectCustomGroup,
    selectFavoriteHistory,
  };
}
