import { useEffect, useId, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { MacPermission, MacPermissions, PermissionAction } from '../../shared/desktop.js';
import type { StepTrace } from '../../shared/protocol.js';
import { api } from '../api';
import { ErrorLine, Icon, PresenceMark, CopyButton, useResource } from '../components';

const access = /辅助功能|无障碍|设备控制|录屏|屏幕录制|屏幕捕获|accessibility|screen[ _-]?(?:recording|capture)/i;
const missing = /(?<!不)需要|缺少|缺失|未(?:授予|允许|开启|打开|授权)|不足|拒绝|请.{0,10}(?:开启|打开|允许|授予)|\b(?:denied|missing|requires?|required|grant|enable|needs?|not (?:granted|authorized|enabled))\b/i;

/** A hint can offer a local checklist. It can never trigger a prompt or select a file. */
export function needsMacPermissions(text: string, steps?: StepTrace[], server?: string) {
  if (/设置\s*(?:→|>|›|里[的]?|中的)\s*系统权限/.test(text)) return true;
  if (access.test(text) && /peekaboo|权限|授权|permission/i.test(text) &&
      (missing.test(text) || /(?:给|为).{0,30}(?:开启|授予|打开)|开启.{0,20}权限后/.test(text))) return true;
  return steps?.some(({ tools }) => tools.some(({ name, summary, output, is_error, status }) => {
    if (!(is_error || status === 'error') || !output || !access.test(output)) return false;
    const peekaboo = server && (name.startsWith(server + '__') || name === 'mcp_call' && summary?.startsWith(server + '/'));
    return !!peekaboo || (/peekaboo/i.test(output) && missing.test(output));
  })) ?? false;
}

const load = () => api.macPermissions();
const kinds: MacPermission[] = ['accessibility', 'screen-recording'];

function GrantFiles({ data, ready, reveal }: {
  data: MacPermissions; ready: boolean; reveal: (target: 'app' | 'peekaboo') => void;
}) {
  const file = (target: 'app' | 'peekaboo', label: string, path: string) =>
    <div className="permission-file">
      <div className="grow"><strong>{label}</strong><code dir="ltr">{path}</code></div>
      <CopyButton text={path} label={'复制 ' + label + ' 路径'} iconOnly />
      <button type="button" className="button quiet icon-button" title="在访达中显示" aria-label={'在访达中显示 ' + label}
        onClick={() => reveal(target)}><Icon name="folder" /></button>
    </div>;
  const daemon = data.source === 'daemon';
  return <details className="permission-files" onToggle={({ currentTarget }) => {
    if (currentTarget.open) currentTarget.scrollIntoView?.({ block: 'nearest' });
  }}>
    <summary><Icon name="down" />{ready ? '查看 Peekaboo 的位置' : '列表里找不到应用？'}</summary>
    {!ready && <p>复制路径，在权限列表下点「＋」。按 <kbd>⇧⌘G</kbd>，粘贴路径，回车后点「打开」。</p>}
    {!ready && file('app', data.app.name + '.app', data.app.path)}
    {data.executable && (!daemon || ready) && <>
      {!daemon && <p>如果系统提示的是 <strong>peekaboo</strong>，请选择这个文件。</p>}
      {file('peekaboo', 'peekaboo', data.executable)}
    </>}
  </details>;
}

/** Shared by Settings and the in-conversation permission sheet. */
export function PermissionGuide({ close, reply, bypassActive = false }: {
  close?: () => void; reply?: () => void; bypassActive?: boolean;
}) {
  const { data, error, loading, refresh } = useResource(load);
  const [pending, setPending] = useState<MacPermission>();
  const [attempted, setAttempted] = useState<MacPermission[]>([]);
  const [issue, setIssue] = useState('');
  const [opened, setOpened] = useState(false);
  useEffect(() => {
    const onFocus = () => void refresh();
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, [refresh]);

  async function act(input: PermissionAction) {
    setIssue('');
    if (input.action === 'request') setPending(input.permission);
    try {
      await api.permissionAction(input);
      if (input.action === 'settings') setOpened(true);
    } catch {
      setIssue(input.action === 'reveal' ? '无法定位文件，请复制路径手动添加。'
        : input.action === 'settings' ? '请手动打开「系统设置 → 隐私与安全」，选择对应的权限。'
        : '未能完成申请，请打开系统设置手动授权。');
    } finally {
      if (input.action === 'request') {
        setAttempted((prev) => [...prev, input.permission]);
        await refresh();
        setPending(undefined);
      }
    }
  }

  const status = error ? null : data;
  const modern = (status?.macOS ?? 0) >= 27;
  const count = kinds.filter((key) => status?.grants[key] === true).length;
  const ready = count === 2;
  const unknown = !status || kinds.some((key) => status.grants[key] === null);
  const bridge = status?.source === 'bridge';
  const daemon = status?.source === 'daemon';
  const app = status?.app.name;
  const waitingForDaemon = daemon && kinds.some((key) => status.grants[key] === false && status.appGrants?.[key] === true);
  const needsApp = daemon && kinds.some((key) => status.grants[key] === false && status.appGrants?.[key] !== true);
  const canDrag = !!status?.app.icon && !ready && (needsApp || status.source === 'local' || status.source === 'app');
  return <section className="permission-guide" aria-label="系统权限">
    <header className="row-heading">
      {!canDrag && <PresenceMark state={loading ? 'busy' : 'idle'} />}
      <div className="grow"><h2>{ready ? (status?.source === 'app' ? app : 'Peekaboo') + ' 已获得两项权限' : '允许 Cortana 查看和操作 Mac'}</h2>
        <p>{!ready ? '系统设置 → 隐私与安全' : daemon ? '当前使用命令行版的后台进程，无需再找 Peekaboo.app。'
          : '你可以随时在系统设置中撤销权限。'}</p>
      </div>
      <span className="permission-count" data-ready={ready && !loading || undefined} role="status">{loading ? '检查中…' : unknown ? '待确认'
        : daemon ? `后台可用 ${count}/2` : `已开启 ${count}/2`}</span>
    </header>
    {status && <>
      {canDrag ? <div className="permission-drag">
        <button type="button" draggable className="permission-drag-app"
          title={`拖动 ${app}.app · 点击在访达中显示`}
          onClick={() => void act({ action: 'reveal', target: 'app' })}
          onDragStart={(event) => {
            event.preventDefault();
            event.stopPropagation();
            setIssue('');
            void api.dragPermissionApp().catch(() => setIssue('无法开始拖动。请点击图标，在访达中拖入应用。'));
          }}>
          <img src={status.app.icon} alt="" draggable={false} />
          <Icon name="pointer" />
        </button>
        <div className="grow"><h3>将 {app} 拖入权限列表</h3>
          <p>点「打开设置」，把图标拖进列表，再打开开关。已有 {app} 时直接开启。</p>
        </div>
      </div> : !ready && <div className="permission-host">
        {needsApp ? <>请在权限列表中打开 <strong>{app}</strong> 的开关。macOS 会检查启动 Peekaboo 的应用，只给命令行文件授权可能不会生效。</>
          : daemon ? <><strong>{app}</strong> 已获授权，Peekaboo 后台进程还无法使用。请重启 Peekaboo 后台进程，并确认启动它的应用已获授权。</>
          : bridge ? <>当前连接到 <strong>{status.bridge || 'Peekaboo Bridge'}</strong>。请在权限列表中为运行它的应用打开开关。</>
          : status.source === 'local' ? <>请在权限列表中打开 <strong>{app}</strong> 的开关。</>
          : status.source === 'unavailable' ? '无法读取 Peekaboo 的权限。请检查 MCP 服务器配置和安装位置，再重新检查。'
          : <>请在权限列表中找到 <strong>{app}</strong>。此处仅检查该应用自身的权限。</>}
      </div>}
      <div className="permission-rows">
        {kinds.map((kind) => {
          const control = kind === 'accessibility';
          const title = control ? modern ? '设备控制与数据访问' : '辅助功能' : '录屏与系统录音';
          const granted = status.grants[kind];
          const appGrant = daemon ? status.appGrants?.[kind] : undefined;
          const request = !attempted.includes(kind) && (status.source === 'local' || status.source === 'app' && control || appGrant === false);
          return <div className="permission-row" key={kind} role="group" aria-label={title}>
            <span className="permission-icon"><Icon name={control ? 'pointer' : 'desktop'} /></span>
            <div className="grow"><h3>{title}</h3>
              <p>{!granted && appGrant === true ? `${app} 已开启，后台未生效`
                : control ? (modern ? '辅助功能 · ' : '') + '点击、输入和切换窗口' : '查看屏幕内容，识别按钮和文字'}</p>
            </div>
            {granted ? <span className="permission-granted"><Icon name="check" />已开启</span>
              : <div className="actions">
                {request && <button type="button" className={canDrag ? 'button quiet' : 'button primary'} disabled={!!pending || loading}
                  aria-label={(daemon ? '为 ' + app + ' ' : '') + '申请' + title} onClick={() => void act({ action: 'request', permission: kind })}>
                  {pending === kind ? '申请中…' : '申请'}</button>}
                <button type="button" className={request && !canDrag ? 'button quiet' : 'button primary'}
                  aria-label={'打开' + title + '设置'} onClick={() => void act({ action: 'settings', permission: kind,
                    ...(canDrag && appGrant !== true && { showDrag: true }) })}>
                  打开设置<Icon name="external" /></button>
              </div>}
          </div>;
        })}
      </div>
      {!bridge && (daemon ? needsApp || ready : !ready) &&
        <GrantFiles data={status} ready={ready} reveal={(target) => void act({ action: 'reveal', target })} />}
    </>}
    <ErrorLine>{error ? '无法检查系统权限，请在 Mac 上重新检查。' : !ready && issue}</ErrorLine>
    {status && <p className="permission-hint">{ready ? close ? '如需继续，请回到对话中回复原消息。' : bypassActive ? '系统权限由 macOS 独立管控；Cortana 内部工具审批当前处于全局 Bypass 模式。' : '具体操作仍遵循原有审批规则。'
      : waitingForDaemon ? '重新检查会读取后台进程的实际权限，不会中断正在执行的任务。'
      : opened ? '如果已开启但仍未生效，请按系统提示退出并重新打开对应应用。'
      : attempted.length ? '没有出现弹窗？点「打开设置」手动开启，返回后会自动检查。'
      : '返回 Cortana 时会自动检查。授权不会自动执行之前的操作。'}</p>}
    <footer className="actions">
      <button type="button" className="button quiet" disabled={loading} onClick={() => { setIssue(''); void refresh(); }}>
        <Icon name="refresh" />重新检查</button>
      {close && <button type="button" className={'button' + (ready ? ' primary' : '')}
        onClick={ready && reply ? reply : close}>{ready ? reply ? '回复这条消息' : '完成' : '稍后再说'}</button>}
    </footer>
  </section>;
}

export function PermissionHint({ onReply }: { onReply?: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [open, setOpen] = useState(false);
  const id = useId();
  useEffect(() => { if (open) dialog.current?.showModal(); }, [open]);
  const close = () => dialog.current?.close();
  return <>
    <button type="button" className="permission-hint-button" aria-haspopup="dialog" aria-controls={open ? id : undefined}
      onClick={() => setOpen(true)}><Icon name="shield" /><strong>Mac 系统权限</strong><span>检查与授权</span><Icon name="arrow" /></button>
    {open && createPortal(<dialog ref={dialog} className="confirm permission-dialog" id={id} aria-label="Mac 系统权限"
      onClose={() => setOpen(false)}>
      <PermissionGuide close={close} reply={onReply && (() => { close(); onReply(); })} />
    </dialog>, document.body)}
  </>;
}
