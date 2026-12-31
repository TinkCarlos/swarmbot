import React from 'react';
import { Robot, EveryUser, Whale } from '@icon-park/react';
import type { Bot, Session, State } from './types';
import sprites from './images/avatars.webp';
import pi from './images/pi.svg';
import cursor from './images/cursor.svg';
import claude from './images/claude.svg';
import codex from './images/codex.svg';
import opencode from './images/opencode.svg';
import antigravity from './images/antigravity.svg';

const tools: Record<string, string> = { pi, cursor, claude, codex, opencode, antigravity };
type Identity = Partial<Pick<Bot, 'avatar' | 'name' | 'id'>>;

export function avatarIndex(bot?: Identity) {
  if (bot?.avatar && /^(?:[0-9]|1[0-3])$/.test(bot.avatar)) return Number(bot.avatar);
  const key = bot?.id || bot?.name || '';
  let value = 0;
  for (const char of key) value = (Math.imul(31, value) + char.charCodeAt(0)) >>> 0;
  return value % 14;
}
export function BotAvatar({ bot, size = 32 }: { bot?: Identity; size?: number }) {
  const id = avatarIndex(bot);
  return (
    <span
      role='img'
      aria-label={bot?.name || 'Bot'}
      data-bot-avatar={id}
      style={{
        display: 'inline-block',
        width: size,
        height: size,
        flex: 'none',
        verticalAlign: 'middle',
        backgroundImage: 'url(' + sprites + ')',
        backgroundSize: '700% 200%',
        backgroundRepeat: 'no-repeat',
        backgroundPosition: ((id % 7) * 100) / 6 + '% ' + Math.floor(id / 7) * 100 + '%',
      }}
    />
  );
}
export function ToolMark({ id, size = 16 }: { id: string; size?: number }) {
  if (id === 'dsh') return <Whale theme='filled' fill='var(--primary)' size={size} aria-hidden='true' />;
  if (id === 'group') return <EveryUser size={size} />;
  if (!Object.hasOwn(tools, id)) return <Robot size={size} />;
  return (
    <img
      className='swarm-tool-mark'
      data-tool={id}
      width={size}
      height={size}
      alt=''
      draggable={false}
      src={tools[id]}
      style={{ width: size, height: size, objectFit: 'contain', flex: 'none', verticalAlign: 'middle' }}
    />
  );
}
export function SessionAvatar({ session: s, data, size = 32 }: { session: Session; data: State; size?: number }) {
  if (s.kind === 'solo') return <ToolMark id={s.targetId} size={size > 23 ? size * 0.74 : size} />;
  if (s.kind === 'bot')
    return <BotAvatar bot={data.bots.find((b) => b.id === s.targetId) || { id: s.targetId }} size={size} />;
  const g = data.groups.find((item) => item.id === s.targetId);
  const ids = [g?.ownerId, ...(g?.memberIds || [])].filter(Boolean);
  if (ids.length < 2)
    return <BotAvatar bot={data.bots.find((b) => b.id === ids[0]) || { id: s.targetId }} size={size} />;
  return (
    <span style={{ position: 'relative', display: 'inline-block', width: size, height: size, flex: 'none' }}>
      {ids.slice(0, 2).map((id, i) => (
        <span key={id} style={{ position: 'absolute', left: i * size * 0.32, top: i * size * 0.32, lineHeight: 1 }}>
          <BotAvatar bot={data.bots.find((b) => b.id === id)} size={size * 0.68} />
        </span>
      ))}
    </span>
  );
}
