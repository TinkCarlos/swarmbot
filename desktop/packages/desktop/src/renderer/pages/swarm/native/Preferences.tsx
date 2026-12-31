import React, { useEffect, useState } from 'react';
import { Select, Switch } from '@arco-design/web-react';
import { useTranslation } from 'react-i18next';
import css from '../InboxShell.module.css';

const read = (key: string) => localStorage.getItem('inbox.' + key) === '1';
function apply(key: string, on: boolean) {
  document.documentElement.setAttribute('data-inbox-' + key, on ? 'on' : 'off');
}
export function useInboxSettings() {
  useEffect(() => {
    for (const key of ['compact', 'motion', 'hideicons']) apply(key, read(key));
  }, []);
}

/** Only settings specific to project conversations; native appearance owns fonts and theme. */
export default function InboxPreferences() {
  const zh = useTranslation().i18n.language?.startsWith('zh');
  const [, refresh] = useState(0);
  function change(key: string, value: boolean) {
    localStorage.setItem('inbox.' + key, value ? '1' : '0');
    apply(key, value);
    refresh((n) => n + 1);
  }
  return (
    <section className='settings-section'>
      <div className='settings-section__title'>{zh ? '项目与工具会话' : 'Project and tool conversations'}</div>
      <div>
        <div className={css.toggle}>
          <span className={css.push}>{zh ? '会话列表密度' : 'List density'}</span>
          <Select
            aria-label={zh ? '会话列表密度' : 'List density'}
            style={{ width: 118 }}
            size='small'
            value={read('compact') ? 'compact' : 'normal'}
            onChange={(v) => change('compact', v === 'compact')}
            options={[
              { value: 'normal', label: zh ? '标准' : 'Normal' },
              { value: 'compact', label: zh ? '紧凑' : 'Compact' },
            ]}
          />
        </div>
        <div className={css.toggle}>
          <span className={css.push}>{zh ? '显示工具来源图标' : 'Show tool icons'}</span>
          <Switch
            aria-label={zh ? '显示工具来源图标' : 'Show tool icons'}
            checked={!read('hideicons')}
            onChange={(v) => change('hideicons', !v)}
          />
        </div>
        <div className={css.toggle}>
          <span className={css.push}>{zh ? '减少动态效果' : 'Reduce motion'}</span>
          <Switch
            aria-label={zh ? '减少动态效果' : 'Reduce motion'}
            checked={read('motion')}
            onChange={(v) => change('motion', v)}
          />
        </div>
      </div>
    </section>
  );
}
