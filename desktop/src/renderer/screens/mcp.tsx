import { useState, type FormEvent } from 'react';
import type { McpPrompt, McpServer } from '../../shared/protocol.js';
import { api } from '../api';
import { Badge, Confirm, Empty, ErrorLine, Fields, HeaderActions, Icon, useResource, type Notify } from '../components';
import { errorText, mcpPromptCommand, relativeTime } from '../format';

const loadStatus = () => api.request('mcp_status');

const serverStates: Record<string, string> = {
  idle: '空闲', ready: '已连接', connected: '已连接', connecting: '连接中',
  starting: '启动中', failed: '连接失败', backoff: '等待重试', disabled: '已停用', unknown: '待发现',
};

function needsAttention(server: McpServer) {
  return server.denied || !!server.last_error || server.state === 'failed';
}

function Server({ server, command, compact, configure, permissions }: {
  permissions?: () => void;
  server: McpServer; compact: boolean; command: (text: string) => void; configure: (server?: string) => void;
}) {
  const oauth = server.logged_in === null ? '未启用' : server.logged_in ? '已登录' : '待登录';
  const interval = (ms: number) => Math.ceil(ms / 1000) + ' 秒';
  return <details className="surface server-card" open={!compact || needsAttention(server)}>
    <summary className="row-heading card-header">
      <span className="item-icon"><Icon name="mcp" /></span>
      <div className="grow"><h2 title={server.name}>{server.name}</h2>{server.description && <p className="meta">{server.description}</p>}</div>
      <Badge tone={needsAttention(server) ? 'danger' : server.state === 'ready' || server.state === 'connected' ? 'accent' : server.state === 'backoff' || server.state === 'connecting' ? 'warning' : ''}>{serverStates[server.state] ?? server.state}</Badge>
      <Icon name="down" />
    </summary>
    <Fields rows={[
      ['传输', server.transport], ['工具', `${server.tools} / ${server.tools_total}`],
      ['常驻工具', server.always_loaded], ['提示词', server.prompts],
      ['资源', server.has_resources ? '可用' : '无'], ['OAuth', oauth],
      ['目录缓存', server.cached_at == null ? '未缓存' : relativeTime(server.cached_at)],
    ]} />
    <div className="tags server-tags">
      {server.protocol && <Badge>协议 {server.protocol}</Badge>}
      {server.dropped > 0 && <Badge>省略 {server.dropped} 个工具</Badge>}
      {(server.expired || server.changed) && <Badge tone="warning">目录待刷新</Badge>}
      {server.retry_in_ms != null && <Badge>约 {interval(server.retry_in_ms)}后可重试</Badge>}
      {server.idle_ms != null && <Badge>已空闲 {interval(server.idle_ms)}</Badge>}
      {server.denied && <Badge tone="danger">凭据被拒绝</Badge>}
    </div>
    <ErrorLine>{server.last_error}</ErrorLine>
    <div className="actions server-actions">
      <button className="button" onClick={() => configure(server.name)}><Icon name="edit" />编辑配置</button>
      {permissions && <button className="button" onClick={permissions}><Icon name="shield" />系统权限</button>}
      {server.logged_in !== null && <button className="button quiet" onClick={() => command('/mcp login ' + server.name)}>
        {server.logged_in ? '重新登录' : '登录'}<Icon name="arrow" /></button>}
    </div>
  </details>;
}

function PromptForm({ prompt, command }: { prompt: McpPrompt; command: (text: string) => void }) {
  const [values, setValues] = useState<Record<string, string>>({});
  function submit(event: FormEvent) {
    event.preventDefault();
    const args = prompt.arguments.flatMap(({ name }) => Object.hasOwn(values, name) ? [[name, values[name]] as const] : []);
    command(mcpPromptCommand(prompt.server, prompt.name, args));
  }
  return <details className="mcp-prompt">
    <summary><strong>{prompt.title || prompt.name}</strong><span className="meta">{prompt.server} / {prompt.name}</span></summary>
    {prompt.description && <p className="meta">{prompt.description}</p>}
    <form onSubmit={submit}>
      {prompt.arguments.map((arg) => <label className="argument" key={arg.name}>
        <span>{arg.name}{arg.required && <span className="required"> *</span>}</span>
        {arg.description && <small>{arg.description}</small>}
        <textarea rows={1} value={Object.hasOwn(values, arg.name) ? values[arg.name] : ''}
          onChange={(event) => setValues({ ...values, [arg.name]: event.target.value })} />
      </label>)}
      <button className="button primary" type="submit">在对话中运行 <Icon name="arrow" /></button>
    </form>
  </details>;
}

export function McpScreen({ command, notify, actions, configure, permissions }: {
  permissions?: { server: string; open: () => void };
  command: (text: string) => void; notify: Notify; actions: HTMLElement | null; configure: (server?: string) => void;
}) {
  const status = useResource(loadStatus, 10_000);
  const [prompts, setPrompts] = useState<McpPrompt[] | null>(null);
  const [discovery, setDiscovery] = useState({ active: false, error: '' });
  const [server, setServer] = useState('');
  const [confirmation, setConfirmation] = useState<{ key?: string } | null>(null);
  const [revoking, setRevoking] = useState(false);
  const [filter, setFilter] = useState('');
  const [showAll, setShowAll] = useState(false);
  const mcp = status.data?.enabled ? status.data : null;
  const term = filter.trim().toLocaleLowerCase();
  const servers = mcp?.servers.filter(({ name, description }) => !term ||
    [name, description, name === permissions?.server ? 'Peekaboo 系统权限' : ''].some((field) => field?.toLocaleLowerCase().includes(term)))
    .sort((a, b) => Number(needsAttention(b)) - Number(needsAttention(a))) ?? [];
  const compact = (mcp?.servers.length ?? 0) > 4;
  const visible = showAll ? servers : servers.slice(0, 6);

  async function discover() {
    setDiscovery({ active: true, error: '' });
    try {
      const response = await api.request('mcp_prompts', server ? { server } : {});
      setPrompts(response.prompts);
      setDiscovery({ active: false, error: '' });
    } catch (error) {
      setDiscovery({ active: false, error: errorText(error) });
    }
  }

  async function revoke(pending: { key?: string }) {
    setConfirmation(null);
    setRevoking(true);
    try {
      const { removed } = await api.request('mcp_revoke', pending.key === undefined ? { all: true } : { key: pending.key });
      notify(removed.length ? `已撤销 ${removed.length} 项授权` : '没有可撤销的授权');
      await status.refresh();
    } catch (error) {
      notify(errorText(error), true);
    } finally {
      setRevoking(false);
    }
  }

  return <section className="pane-scroll" aria-label="MCP 状态">
    <HeaderActions target={actions}>
      <button className="button quiet icon-button" title="配置 MCP 服务器" aria-label="配置 MCP 服务器" onClick={() => configure()}><Icon name="settings" /></button>
      <button className="button" disabled={status.loading} onClick={() => void status.refresh()}><Icon name="refresh" />刷新</button>
    </HeaderActions>
    {mcp && <div className="list-toolbar">
      <p className="meta">{mcp.enabled_servers} 台已启用 · {mcp.configured} 台已配置</p>
      {(compact || filter) && <label className="search-input"><Icon name="search" /><input type="search"
        aria-label="搜索服务器" placeholder="搜索服务器名称或描述" value={filter}
        onChange={(event) => { setFilter(event.target.value); setShowAll(false); }} /></label>}
    </div>}
    <ErrorLine>{status.error}</ErrorLine>
    {status.loading && !status.data && <Empty>载入 MCP 状态…</Empty>}
    {status.data && !status.data.enabled && <div className="work-empty"><Icon name="mcp" /><h2>MCP 尚未启用</h2>
      <button className="button primary" onClick={() => configure()}>配置服务器</button></div>}
    {mcp && <>
      {visible.length ? <div className="server-grid">{visible.map((server) =>
        <Server key={server.name} server={server} compact={compact} command={command} configure={configure}
          permissions={server.name === permissions?.server ? permissions.open : undefined} />)}</div>
        : <Empty>{term ? '没有匹配的服务器。' : '没有已启用的 MCP 服务器。'}</Empty>}
      {servers.length > 6 && <button type="button" className="button quiet show-servers" aria-expanded={showAll}
        onClick={() => setShowAll(!showAll)}>{showAll ? '收起服务器列表' : `查看全部 ${servers.length} 台服务器`}</button>}
      <section className="surface settings-group">
        <h2>当前对话已加载的工具</h2>
        {mcp.mounted.length ? <div className="tags">{mcp.mounted.map((name) => <code className="chip" key={name}>{name}</code>)}</div>
          : <p className="meta">当前没有已加载的工具。</p>}
      </section>
      <section className="surface settings-group">
        <div className="row-heading"><h2 className="grow">已保存的授权</h2>
          <button className="button quiet danger-text" disabled={revoking || (!mcp.approvals.length && !mcp.sites.length)}
            onClick={() => setConfirmation({})}>撤销全部</button></div>
        {([
          ['工具与资源', mcp.approvals], ['网站', mcp.sites],
        ] as const).map(([title, keys]) => <div className="approval-group" key={title}>
          <h3>{title}</h3>
          {!keys.length && <p className="meta">无</p>}
          {keys.map((key) => <div className="approval-row" key={key}>
            <code>{key}</code><button className="button quiet" disabled={revoking} onClick={() => setConfirmation({ key })}>撤销</button>
          </div>)}
        </div>)}
      </section>
      <section className="surface settings-group">
        <div className="row-heading wrap"><h2 className="grow">服务器提示词</h2>
          <div className="actions">
            <select aria-label="提示词服务器" value={server} disabled={discovery.active} onChange={(event) => {
              setServer(event.target.value);
              setPrompts(null);
            }}>
              <option value="">所有服务器</option>
              {mcp.servers.map(({ name }) => <option key={name}>{name}</option>)}
            </select>
            <button className="button" disabled={discovery.active || !mcp.servers.length}
              onClick={() => void discover()}>{discovery.active ? '正在发现…' : '发现提示词'}</button>
          </div>
        </div>
        <ErrorLine>{discovery.error}</ErrorLine>
        {prompts && !prompts.length && <p className="meta">没有可用的提示词。</p>}
        {prompts?.map((prompt) => <PromptForm key={prompt.server + ':' + prompt.name} prompt={prompt} command={command} />)}
      </section>
    </>}
    {confirmation && <Confirm title={confirmation.key ? '撤销这项授权？' : '撤销全部保存的授权？'}
      action={confirmation.key ? '撤销授权' : '撤销全部'} onCancel={() => setConfirmation(null)} onConfirm={() => void revoke(confirmation)}>
      {confirmation.key || '这会移除保存的工具、资源和网站授权。'}
    </Confirm>}
  </section>;
}
