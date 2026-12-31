import React, { useContext } from 'react';
import { useTranslation } from 'react-i18next';
import SettingsPageHeader from '../components/SettingsPageHeader';
import SettingsPageWrapper from '../components/SettingsPageWrapper';
import { Collaboration } from '@renderer/pages/swarm/native/Integration';

const BotSettings: React.FC = () => {
  const { t, i18n } = useTranslation();
  const zh = !i18n.language || i18n.language.startsWith('zh');
  const hub = useContext(Collaboration);

  return (
    <SettingsPageWrapper>
      <SettingsPageHeader
        title={t('settings.bots')}
        description={
          zh
            ? '管理协作 Bot 的分工提示词、系统指令、工具与模型、权限模式、沙箱与备用链路。'
            : 'Configure collaboration bot prompts, tools, models, permissions, sandbox, and fallback chains.'
        }
        data-testid='settings-bots-header'
      />
      <div className='mt-16px'>
        {hub?.renderBotsPage ? (
          hub.renderBotsPage()
        ) : (
          <div className='text-13px text-t-secondary py-24px'>
            {zh ? '当前环境未启用 SwarmBot 协作服务。' : 'SwarmBot collaboration service is unavailable.'}
          </div>
        )}
      </div>
    </SettingsPageWrapper>
  );
};

export default BotSettings;
