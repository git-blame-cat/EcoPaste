import type { FC } from "react";
import { isMobile } from "@/utils/is";
import HeaderDesktopBar from "./header/HeaderDesktopBar";
import HeaderMobileView from "./header/HeaderMobileView";
import { useHeaderController } from "./header/useHeaderController";

/**
 * 剪贴板顶部栏：桌面端为极简搜索 + 居中画板胶囊 + 更多菜单，移动端为顶部操作条 + 横向分组滑块。
 */
const Header: FC = () => {
  const controller = useHeaderController();

  if (isMobile()) {
    return (
      <HeaderMobileView
        category={controller.category}
        customGroups={controller.customGroups}
        groupId={controller.groupId}
        isAllActive={controller.isAllActive}
        isFavoriteActive={controller.isFavoriteActive}
        moreMenuItems={controller.moreMenuItems}
        onKeywordChange={controller.handleKeywordChange}
        onMoreMenuClick={controller.handleMoreMenuClick}
        onSelectAll={controller.selectAllHistory}
        onSelectCustomGroup={controller.selectCustomGroup}
        onSelectFavorite={controller.selectFavoriteHistory}
        range={controller.range}
        searchBlurToken={controller.searchBlurToken}
        searchClearToken={controller.searchClearToken}
        searchFocusCursor={controller.searchFocusCursor}
        searchFocusToken={controller.searchFocusToken}
        searchHandoffSessionId={controller.searchHandoffSessionId}
        searchValue={controller.searchValue}
      />
    );
  }

  return (
    <HeaderDesktopBar
      customGroups={controller.customGroups}
      groupId={controller.groupId}
      isAllActive={controller.isAllActive}
      isFavoriteActive={controller.isFavoriteActive}
      isPinned={controller.isPinned}
      moreMenuItems={controller.moreMenuItems}
      onClearClipboardItems={controller.handleClearClipboardItems}
      onClosePopover={controller.closePopover}
      onCloseSearchBar={controller.closeSearchBar}
      onDeleteGroup={controller.handleDeleteGroup}
      onEditGroup={controller.handleEditGroup}
      onFocusSearch={controller.focusSearch}
      onGroupPopoverSubmit={controller.handleGroupPopoverSubmit}
      onKeywordChange={controller.handleKeywordChange}
      onMoreMenuClick={controller.handleMoreMenuClick}
      onOpenCreateGroup={controller.handleOpenCreateGroup}
      onSelectAll={controller.selectAllHistory}
      onSelectCustomGroup={controller.selectCustomGroup}
      onSelectFavorite={controller.selectFavoriteHistory}
      popoverGroup={controller.popoverGroup}
      popoverMode={controller.popoverMode}
      popoverOpen={controller.popoverOpen}
      searchBlurToken={controller.searchBlurToken}
      searchClearToken={controller.searchClearToken}
      searchFocusCursor={controller.searchFocusCursor}
      searchFocusToken={controller.searchFocusToken}
      searchHandoffSessionId={controller.searchHandoffSessionId}
      searchOpen={controller.searchOpen}
      searchValue={controller.searchValue}
    />
  );
};

export default Header;
