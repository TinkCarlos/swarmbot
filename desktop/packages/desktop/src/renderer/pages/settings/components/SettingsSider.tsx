import FlexFullContainer from '@/renderer/components/layout/FlexFullContainer';
import { isElectronDesktop, resolveExtensionAssetUrl } from '@/renderer/utils/platform';
import { type IExtensionSettingsTab } from '@/common/adapter/ipcBridge';
import { useExtI18n } from '@/renderer/hooks/system/useExtI18n';
import { useExtensionSettingsTabs } from '@/renderer/hooks/system/useExtensionSettingsTabs';
import {
  Cat,
  Communication,
  Computer,
  Earth,
  Inbox,
  Info,
  Lightning,
  LinkCloud,
  Puzzle,
  Robot,
  Search,
  Speed,
  System,
  Toolkit,
} from '@icon-park/react';
import classNames from 'classnames';
import React, { useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useLocation, useNavigate } from 'react-router-dom';
import { Button, Tooltip } from '@arco-design/web-react';
import { getSiderTooltipProps } from '@/renderer/utils/ui/siderTooltip';

/** Builtin settings tab IDs in display order (must match router paths). */
export const BUILTIN_TAB_IDS = [
  'agent',
  'bots',
  'model',
  'skills',
  'tools',
  'appearance',
  'webui',
  'pet',
  'system',
  'archived',
  'about',
] as const;

export const isSettingsPath = (pathname: string, path: string) =>
  pathname === `/settings/${path}` || pathname.startsWith(`/settings/${path}/`);

/**
 * Legacy anchor IDs that have been merged into other tabs.
 * When an extension anchors to one of these, it is redirected to the new host.
 * This keeps older extensions working without requiring them to update.
 */
export const LEGACY_ANCHOR_REMAP: Record<string, string> = {
  'skills-hub': 'skills',
  capabilities: 'skills',
  display: 'appearance',
};

/**
 * Group headers displayed above specific builtin tabs.
 * The header is rendered once, immediately before the first item whose id matches.
 * Extension tabs anchored between these builtins inherit the enclosing group visually.
 */
const GROUP_HEADER_BEFORE: Record<string, string> = {
  agent: 'settings.groupAiCore',
  appearance: 'settings.groupApp',
  archived: 'settings.archived.title',
  about: 'settings.groupAbout',
};

type SiderItem = {
  id: string;
  label: string;
  icon: React.ReactElement;
  isImageIcon?: boolean;
  /** Route path segment — for builtins: `/settings/{path}`, for extensions: `/settings/ext/{id}` */
  path: string;
};

const SettingsSider: React.FC<{ collapsed?: boolean; tooltipEnabled?: boolean }> = ({
  collapsed = false,
  tooltipEnabled = false,
}) => {
  const navigate = useNavigate();
  const { t } = useTranslation();
  const { pathname } = useLocation();
  const isDesktop = isElectronDesktop();
  const [searchQuery, setSearchQuery] = useState('');

  const extensionTabs = useExtensionSettingsTabs();
  const { resolveExtTabName } = useExtI18n();

  const { menus, groupHeaderAt } = useMemo(() => {
    // Build builtin items
    const builtinMap: Record<string, SiderItem> = {
      model: { id: 'model', label: t('settings.model'), icon: <LinkCloud />, path: 'model' },
      agent: {
        id: 'agent',
        label: t('settings.agents', { defaultValue: 'Agents' }),
        icon: <Speed />,
        path: 'agent',
      },
      bots: {
        id: 'bots',
        label: t('settings.bots', { defaultValue: 'Bots' }),
        icon: <Robot />,
        path: 'bots',
      },
      skills: {
        id: 'skills',
        label: t('settings.skills', { defaultValue: 'Skills' }),
        icon: <Lightning />,
        path: 'skills',
      },
      tools: {
        id: 'tools',
        label: t('settings.tools', { defaultValue: 'Tools' }),
        icon: <Toolkit />,
        path: 'tools',
      },
      appearance: { id: 'appearance', label: t('settings.appearancePanel'), icon: <Computer />, path: 'appearance' },
      webui: {
        id: 'webui',
        label: t('settings.webui'),
        icon: isDesktop ? <Earth /> : <Communication />,
        path: 'webui',
      },
      pet: { id: 'pet', label: t('pet.desktopPet'), icon: <Cat />, path: 'pet' },
      system: { id: 'system', label: t('settings.system'), icon: <System />, path: 'system' },
      archived: {
        id: 'archived',
        label: t('settings.archived.navLabel'),
        icon: <Inbox />,
        path: 'archived',
      },
      about: { id: 'about', label: t('settings.about'), icon: <Info />, path: 'about' },
    };

    // Start with ordered builtin IDs, hiding desktop-only tabs in browser mode
    const hasSwarm = typeof window !== 'undefined' && Boolean(window.swarm);
    const result: SiderItem[] = BUILTIN_TAB_IDS.filter(
      (id) => (isDesktop || id !== 'pet') && (hasSwarm || id !== 'bots')
    ).map((id) => builtinMap[id]);

    // Extension tabs with position anchoring
    const beforeMap = new Map<string, IExtensionSettingsTab[]>();
    const afterMap = new Map<string, IExtensionSettingsTab[]>();
    const unanchored: IExtensionSettingsTab[] = [];

    for (const tab of extensionTabs) {
      if (!tab.position) {
        unanchored.push(tab);
        continue;
      }
      const { relativeTo: rawAnchor, placement } = tab.position;
      const anchor = LEGACY_ANCHOR_REMAP[rawAnchor] ?? rawAnchor;
      if (!result.some((item) => item.id === anchor)) {
        unanchored.push(tab);
        continue;
      }
      const map = placement === 'before' ? beforeMap : afterMap;
      let list = map.get(anchor);
      if (!list) {
        list = [];
        map.set(anchor, list);
      }
      list.push(tab);
    }

    // Helper to create SiderItem from extension tab
    const toSiderItem = (tab: IExtensionSettingsTab): SiderItem => {
      const resolvedIcon = resolveExtensionAssetUrl(tab.icon) || tab.icon;
      return {
        id: tab.id,
        label: resolveExtTabName(tab),
        icon: resolvedIcon ? <img src={resolvedIcon} alt='' className='w-full h-full object-contain' /> : <Puzzle />,
        isImageIcon: Boolean(resolvedIcon),
        path: `ext/${tab.id}`,
      };
    };

    // Insert anchored tabs (reverse iteration to preserve indices)
    for (let i = result.length - 1; i >= 0; i--) {
      const builtinId = result[i].id;
      const afters = afterMap.get(builtinId);
      if (afters) {
        result.splice(i + 1, 0, ...afters.map(toSiderItem));
      }
      const befores = beforeMap.get(builtinId);
      if (befores) {
        result.splice(i, 0, ...befores.map(toSiderItem));
      }
    }

    // Append unanchored before "system"
    if (unanchored.length > 0) {
      const systemIdx = result.findIndex((item) => item.id === 'system');
      const insertIdx = systemIdx >= 0 ? systemIdx : result.length;
      result.splice(insertIdx, 0, ...unanchored.map(toSiderItem));
    }

    // Compute group header render positions.
    //
    // A header must appear before the first *visible* item of its group, which may
    // be an extension tab anchored with placement='before' to the group's first
    // builtin — not the builtin itself. Otherwise such an extension would render
    // above the header and visually belong to the previous group.
    const headerAt = new Map<number, string>();
    for (const [builtinId, headerKey] of Object.entries(GROUP_HEADER_BEFORE)) {
      const builtinIdx = result.findIndex((item) => item.id === builtinId);
      if (builtinIdx < 0) continue;
      const beforeCount = beforeMap.get(builtinId)?.length ?? 0;
      headerAt.set(builtinIdx - beforeCount, headerKey);
    }

    return { menus: result, groupHeaderAt: headerAt };
  }, [t, isDesktop, extensionTabs, resolveExtTabName]);

  const { visibleItems, firstIndexOfGroup } = useMemo(() => {
    const query = collapsed ? '' : searchQuery.trim().toLowerCase();
    const itemGroup = new Map<string, string>();
    let currentGroupKey: string | undefined;
    for (let i = 0; i < menus.length; i++) {
      const headerKey = groupHeaderAt.get(i);
      if (headerKey) {
        currentGroupKey = headerKey;
      }
      if (currentGroupKey) {
        itemGroup.set(menus[i].id, currentGroupKey);
      }
    }

    const filtered = query
      ? menus.filter((item) => item.label.toLowerCase().includes(query) || item.id.toLowerCase().includes(query))
      : menus;

    const firstIdxMap = new Map<number, string>();
    let lastGroup: string | undefined;
    for (let i = 0; i < filtered.length; i++) {
      const gk = itemGroup.get(filtered[i].id);
      if (gk && gk !== lastGroup) {
        firstIdxMap.set(i, gk);
        lastGroup = gk;
      }
    }

    return { visibleItems: filtered, firstIndexOfGroup: firstIdxMap };
  }, [menus, groupHeaderAt, searchQuery, collapsed]);

  const settingsSearchLabel = t('settings.searchItems');
  const siderTooltipProps = getSiderTooltipProps(tooltipEnabled);
  let renderedGroupCount = 0;
  return (
    <div
      className={classNames('h-full settings-sider flex flex-col gap-2px overflow-y-auto overflow-x-hidden', {
        'settings-sider--collapsed': collapsed,
      })}
    >
      {!collapsed && (
        <div className='shrink-0 pb-8px'>
          <div
            style={{
              fontSize: 16,
              lineHeight: '22px',
              fontWeight: 600,
              color: 'var(--text-primary)',
              padding: '8px 12px',
            }}
          >
            {t('settings.title')}
          </div>
          <div
            className='box-border mx-4px flex items-center gap-8px border border-solid border-[var(--border-special)] bg-[var(--bg-base)] transition-colors focus-within:border-[var(--primary)]'
            style={{
              height: 36,
              borderRadius: 8,
              padding: '0 12px',
            }}
          >
            <Search
              theme='outline'
              size='14'
              strokeWidth={3}
              className='shrink-0 leading-none text-t-tertiary'
              aria-hidden='true'
            />
            <input
              type='text'
              aria-label={settingsSearchLabel}
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={settingsSearchLabel}
              data-testid='settings-search-input'
              className='w-full h-full box-border min-w-0 flex-1 border-none bg-transparent p-0 text-13px text-t-primary outline-none placeholder:text-t-tertiary'
            />
          </div>
        </div>
      )}
      {!collapsed && visibleItems.length === 0 ? (
        <div
          className='px-11px py-16px text-12px text-t-tertiary text-center select-none'
          data-testid='settings-search-empty'
        >
          {t('settings.noMatchingItems')}
        </div>
      ) : null}
      {visibleItems.map((item, index) => {
        const isSelected = isSettingsPath(pathname, item.path);
        const groupHeaderKey = firstIndexOfGroup.get(index);
        const showDivider = Boolean(groupHeaderKey && !collapsed && renderedGroupCount > 0);
        if (groupHeaderKey && !collapsed) {
          renderedGroupCount += 1;
        }
        const groupHeader =
          groupHeaderKey && !collapsed ? (
            <>
              {showDivider && (
                <div
                  aria-hidden='true'
                  style={{
                    height: 1,
                    background: 'var(--border-light)',
                    margin: '8px 10px 4px',
                    flexShrink: 0,
                  }}
                />
              )}
              <div
                className='settings-sider__group-header flex items-center select-none shrink-0'
                style={{
                  fontSize: 12,
                  lineHeight: '16px',
                  fontWeight: 500,
                  color: 'var(--bg-6)',
                  padding: '6px 12px 4px',
                }}
              >
                {t(groupHeaderKey)}
              </div>
            </>
          ) : null;
        return (
          <React.Fragment key={item.id}>
            {groupHeader}
            <Tooltip {...siderTooltipProps} content={item.label} position='right'>
              <Button
                type='text'
                aria-label={item.label}
                aria-current={isSelected ? 'page' : undefined}
                data-settings-id={item.id}
                data-settings-path={item.path}
                data-active={isSelected ? 'true' : undefined}
                style={{
                  height: 36,
                  borderRadius: 8,
                  padding: collapsed ? 0 : '0 12px',
                }}
                className={classNames(
                  'settings-sider__item flex items-center gap-8px cursor-pointer overflow-hidden shrink-0 transition-colors',
                  collapsed ? 'w-full justify-center' : '!justify-start',
                  {
                    'hover:bg-fill-3': !isSelected,
                    '!bg-fill-3': isSelected,
                  }
                )}
                onClick={() => {
                  Promise.resolve(navigate(`/settings/${item.path}`, { replace: true })).catch((error) => {
                    console.error('Navigation failed:', error);
                  });
                }}
              >
                {/* Leading icon — 22px slot to align with main sider rows */}
                <span className='size-22px flex items-center justify-center shrink-0 line-height-0'>
                  {item.isImageIcon ? (
                    <span className='w-16px h-16px flex items-center justify-center'>{item.icon}</span>
                  ) : (
                    React.cloneElement(
                      item.icon as React.ReactElement<{
                        theme?: string;
                        size?: string | number;
                        className?: string;
                        strokeWidth?: number;
                      }>,
                      {
                        theme: 'outline',
                        size: '16',
                        strokeWidth: 3,
                        className: isSelected
                          ? 'block leading-none text-[var(--mira-settings-active-fg,#ffffff)]'
                          : 'block leading-none text-t-secondary',
                      }
                    )
                  )}
                </span>
                <FlexFullContainer className='h-24px collapsed-hidden'>
                  <div
                    className={classNames(
                      'settings-sider__item-label block w-full truncate text-start text-13px font-500 lh-24px',
                      isSelected ? 'text-[var(--mira-settings-active-fg,#ffffff)]' : 'text-t-primary'
                    )}
                  >
                    {item.label}
                  </div>
                </FlexFullContainer>
              </Button>
            </Tooltip>
          </React.Fragment>
        );
      })}
    </div>
  );
};

export default SettingsSider;
