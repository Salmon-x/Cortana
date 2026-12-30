import { useId, useLayoutEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import type { ConfigTable, McpCatalog } from '../../shared/desktop.js';
import type { McpPrompt, McpServer, McpStatus } from '../../shared/protocol.js';
import { api } from '../api';
import {
  Badge, Confirm, Empty, ErrorLine, Fields, HeaderActions, Icon, useClock, useMinWidth, useResource, type Notify,
} from '../components';
import { isTable, tableAt } from '../configuration';
import { errorText, mcpPromptCommand, relativeTime } from '../format';
import { catalogState, ServerConfig, ServerPolicy, Tools, type McpService } from './mcp-tools';

type Status = Extract<McpStatus, { enabled: true }>;
type Actions = {
  command: (text: string) => void;
  configure: (server?: string) => void;
  permissions?: { server: string; open: () => void };
};
type Tab = 0 | 1 | 2;
type Selection = { name: string; tab: Tab; expanded?: string; jump?: number };
type ServiceProps = Actions & {
  service: McpService;
  mcp: Status;
  sampledAt: number;
  catalogStatus: McpCatalog['status'];
  selection: Selection;
  select: (selection: Selection) => void;
};

const loadStatus = async () => ({ ...await api.request('mcp_status'), sampledAt: Date.now() });

async function loadSettings() {
  const reply = await api.configuration?.({ action: 'read' });
  return reply?.ok ? tableAt(reply.snapshot.settings, ['mcp', 'servers']) : {};
}

function services(mcp: Status, settings: ConfigTable, catalog: McpCatalog | null) {
  const result: McpService[] = mcp.servers.map((server) => {
    const { name, description, transport } = server;
    const config = Object.hasOwn(settings, name) ? settings[name] : undefined;
    return {
      name, description, transport: transport === 'stdio' ? 'stdio' : 'HTTP', runtime: server,
      config: isTable(config) ? config : undefined,
      cache: catalog && Object.hasOwn(catalog.servers, name) ? catalog.servers[name] : undefined,
    };
  });
  result.sort((a, b) => priority(b.runtime) - priority(a.runtime));
  const enabled = new Set(result.map(({ name }) => name));
  for (const [name, config] of Object.entries(settings)) {
    if (!isTable(config) || config.enabled !== false || enabled.has(name)) continue;
    const http = config.type === 'http' || config.type === 'streamable-http' || config.type === 'streamable_http'
      || (typeof config.url === 'string' && !config.command);
    result.push({ name, config, description: typeof config.description === 'string' ? config.description : null,
      transport: http ? 'HTTP' : 'stdio' });
  }
  return result;
}

function priority(server?: McpServer) {
  if (!server) return 0;
  if (server.denied || server.last_error || server.state === 'failed' || server.state === 'backoff') return 2;
  return server.logged_in === false ? 1 : 0;
}

function connected(server?: McpServer) {
  return server?.state === 'ready' || server?.state === 'connected';
}

function health(server?: McpServer) {
  if (!server) return { label: '已停用', tone: '' } as const;
  if (server.denied) return { label: '连接失败', tone: 'danger' } as const;
  if (server.state === 'backoff') return { label: '等待重试', tone: 'warning' } as const;
  if (server.last_error || server.state === 'failed') return { label: '连接失败', tone: 'danger' } as const;
  if (server.logged_in === false) return { label: '待登录', tone: 'warning' } as const;
  if (connected(server)) return { label: '已连接', tone: 'accent' } as const;
  if (server.state === 'connecting') return { label: '连接中', tone: 'warning' } as const;
  if (server.state === 'starting') return { label: '启动中', tone: 'warning' } as const;
  return { label: server.state === 'idle' ? '空闲' : '待发现', tone: '' } as const;
}

function ServiceActions({ service, command, configure, permissions }: Actions & { service: McpService }) {
  const { runtime, name } = service;
  const signIn = runtime?.logged_in === false || (runtime?.logged_in === true && runtime.denied);
  const login = () => command('/mcp login ' + name);
  return <div className="actions server-actions">
    {signIn && <button className="button primary" onClick={login}>{runtime.logged_in ? '重新登录' : '登录'}</button>}
    <button className="button" onClick={() => configure(name)}><Icon name="edit" />编辑配置</button>
    {permissions?.server === name && <button className="button" onClick={permissions.open}><Icon name="shield" />系统权限</button>}
    {runtime?.logged_in && !signIn && <button className="button quiet" onClick={login}>重新登录</button>}
  </div>;
}

function RetryTime({ until }: { until: number }) {
  const now = useClock(true);
  return <strong>{until > now ? '约 ' + Math.ceil((until - now) / 1000) + ' 秒后可重试' : '现在可以重试'}</strong>;
}

function Diagnostic({ server, sampledAt }: { server: McpServer; sampledAt: number }) {
  const backoff = server.state === 'backoff';
  const error = server.last_error;
  if (!error && !server.denied && !backoff) return null;
  const danger = server.denied || (!!error && !backoff);
  const [title, hint, guided]: [string, string, RegExp] = server.denied
    ? server.logged_in === null
      ? ['凭据被拒绝', '请在配置中更新请求头凭据。', /请求头|header|更新.*凭据/i]
      : ['凭据被拒绝', '请重新登录后再试。', /登录|sign in|log ?in/i]
    : backoff ? ['等待退避重试', '请检查服务和网络，等待结束后再调用。', /退避|重连|重试|backoff|reconnect|retry/i]
    : server.transport === 'stdio'
      ? ['连接失败', '请检查启动命令和工作目录。', /启动命令|工作目录/]
      : ['连接失败', '请检查服务器地址与网络连接。', /服务器地址|网络连接/];
  return <aside className="mcp-diagnostic" data-tone={danger ? 'danger' : 'warning'}>
    <Icon name="attention" />
    <div className="grow"><div className="row-heading wrap"><strong>{title}</strong>
      {server.retry_in_ms != null && <RetryTime until={sampledAt + server.retry_in_ms} />}</div>
      {error && <p>{error}</p>}
      {(!error || !guided.test(error)) && <p>{hint}</p>}
    </div>
  </aside>;
}

function Specs({ service }: { service: McpService }) {
  const { runtime: server, cache, config, transport } = service;
  if (!server) return null;
  const cachedAt = server.cached_at ?? cache?.fetched_at;
  const protocol = server.protocol ?? cache?.protocol;
  return <div className="mcp-spec-strip">
    <Fields rows={[
      ['传输', <>{transport}{server.logged_in !== null && ' · OAuth'}
        {server.logged_in !== null && <small>{server.logged_in ? '已登录' : '待登录'}</small>}
        {server.idle_ms != null && <small>已空闲 {Math.ceil(server.idle_ms / 1000)} 秒</small>}</>],
      ['工具', <>{server.tools} / {server.tools_total}
        {server.always_loaded > 0 && <small>常驻 {server.always_loaded}</small>}
        {server.dropped > 0 && <small>省略 {server.dropped} 个工具</small>}</>],
      ['目录缓存', <>{cachedAt == null ? '未缓存' : relativeTime(cachedAt)}
        {protocol && <small>协议 {protocol}</small>}</>],
      ['策略与敏感项', <ServerPolicy config={config} />],
    ]} />
  </div>;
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

function Prompts({ mcp, service, command }: { mcp: Status; service?: McpService; command: Actions['command'] }) {
  const [server, setServer] = useState(service?.name ?? '');
  const [prompts, setPrompts] = useState<McpPrompt[] | null>(null);
  const [discovery, setDiscovery] = useState({ active: false, error: '' });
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

  const cached = service?.cache?.prompts;
  return <>
    <div className="row-heading wrap mcp-prompt-heading">
      {service ? <p className="meta grow">{prompts ? '最新发现' : '本地缓存'}</p> : <h2 className="grow">服务器提示词</h2>}
      <div className="actions">
        {!service && <select aria-label="提示词服务器" value={server} disabled={discovery.active} onChange={(event) => {
          setServer(event.target.value);
          setPrompts(null);
          setDiscovery({ active: false, error: '' });
        }}>
          <option value="">所有服务器</option>
          {mcp.servers.map(({ name }) => <option key={name}>{name}</option>)}
        </select>}
        <button className="button" disabled={discovery.active || !mcp.servers.length}
          onClick={() => void discover()}>{discovery.active ? '正在发现…' : service ? '发现此服务器的提示词' : '发现提示词'}</button>
      </div>
    </div>
    <ErrorLine>{discovery.error}</ErrorLine>
    {prompts && !prompts.length && <p className="meta">没有可用的提示词。</p>}
    {service && !prompts && !cached?.length && <p className="meta">暂无缓存的提示词。</p>}
    {!prompts && cached?.map((prompt) => <details key={prompt.name} className="mcp-prompt">
      <summary><strong>{prompt.title || prompt.name}</strong>
        {prompt.title && <span className="meta">{prompt.name}</span>}</summary>
      {prompt.description && <p className="meta">{prompt.description}</p>}
      {prompt.arguments.map((arg) => <p key={arg.name}><code>{arg.name}</code>{arg.required && <span className="required"> *</span>}
        {arg.description && <span className="meta"> · {arg.description}</span>}</p>)}
    </details>)}
    {prompts?.map((prompt) => <PromptForm key={prompt.server + ':' + prompt.name} prompt={prompt} command={command} />)}
  </>;
}

function Inspector(props: ServiceProps & { compact?: boolean }) {
  const { service, sampledAt, mcp, command, catalogStatus, selection, select, compact } = props;
  const { name, runtime, cache, description } = service;
  const { tone, label } = health(runtime);
  const { tab, expanded } = selection;
  const setTab = (tab: Tab) => select({ ...selection, tab });
  const { count, warning } = catalogState(service, sampledAt);
  const id = useId();
  const tabs = [
    [0, '工具目录', count],
    [1, '配置与资源', null],
    [2, '提示词', cache?.prompts.length ?? runtime?.prompts],
  ] as const;

  const content = <>
    {compact ? <ServiceActions {...props} /> : <header className="mcp-hero">
      <span className="item-icon"><Icon name={service.transport === 'stdio' ? 'terminal' : 'mcp'} /></span>
      <div className="grow">
        <div className="row-heading"><h2 title={name}>{name}</h2>
          {cache?.server_info?.version && <Badge>{cache.server_info.version}</Badge>}
          <Badge tone={tone}>{label}</Badge>
        </div>
        {description && <p>{description}</p>}
      </div>
      <ServiceActions {...props} />
    </header>}
    {runtime ? <>
      <Diagnostic server={runtime} sampledAt={sampledAt} />
      <Specs service={service} />
      <div className="mcp-tabs" role="tablist" aria-label="服务器详情">
        {tabs.map(([index, label, count]) => <button key={label} role="tab" id={id + index}
          aria-controls={id + '-panel'} aria-selected={tab === index} tabIndex={tab === index ? 0 : -1}
          onClick={() => setTab(index)} onKeyDown={(event) => {
            if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
            event.preventDefault();
            const next = (index + (event.key === 'ArrowRight' ? 1 : -1) + tabs.length) % tabs.length;
            setTab(tabs[next][0]);
            document.getElementById(id + next)?.focus();
          }}>{label}{count != null && <span>{count}</span>}
          {index === 0 && warning && <i className="health-dot warning" role="img" aria-label="目录需关注" />}
        </button>)}
      </div>
      <div className="mcp-tab-panel" role="tabpanel" id={id + '-panel'} aria-labelledby={id + tab}>
        {tab === 0 ? <Tools service={service} mcp={mcp} catalogStatus={catalogStatus} sampledAt={sampledAt} compact={compact}
          expanded={expanded} setExpanded={(expanded) => select({ ...selection, expanded })} />
          : tab === 1 ? <ServerConfig service={service} />
          : <Prompts mcp={mcp} service={service} command={command} />}
      </div>
    </> : <>
      <p className="meta">此服务器已停用。在配置中打开「启用服务器」后保存并重启后端。</p>
      <ServerConfig service={service} />
    </>}
  </>;
  return compact ? content : <article className="mcp-inspector" aria-label={name}>{content}</article>;
}

function RailItem({ service, current, select }: { service: McpService; current: boolean; select: () => void }) {
  const { name, runtime, transport } = service;
  const { tone, label } = health(runtime);
  return <button className="mcp-rail-item" aria-current={current ? 'true' : undefined} onClick={select} title={name}>
    <span className={'health-dot ' + tone} />
    <span className="grow"><strong title={name}>{name}</strong>
      <small>{transport}{runtime && ' · ' + runtime.tools + (runtime.tools === runtime.tools_total ? '' : '/' + runtime.tools_total) + ' 工具'}</small>
    </span>
    <Badge tone={tone}>{label}</Badge>
  </button>;
}

function CompactServer(props: ServiceProps & { selected: boolean }) {
  const { service, mcp, selected } = props;
  const { runtime, name, description, transport } = service;
  const { tone, label } = health(runtime);
  const [open, setOpen] = useState(selected || (mcp.servers.length <= 4 && priority(runtime) > 0));
  return <details className="surface server-card" data-target={selected || undefined}
    open={open} onToggle={(event) => {
      if (!open && event.currentTarget.open) props.select(props.selection);
      setOpen(event.currentTarget.open);
    }}>
    <summary className="row-heading card-header">
      <span className="item-icon"><Icon name={transport === 'stdio' ? 'terminal' : 'mcp'} /></span>
      <div className="grow"><h2 title={name}>{name}</h2>
        <p className="meta">{description || transport}</p></div>
      <Badge tone={tone}>{label}</Badge><Icon name="down" />
    </summary>
    {open && <Inspector {...props} compact />}
  </details>;
}

const filters = [
  { label: '全部', matches: () => true },
  { label: '需关注', matches: (server?: McpServer) => priority(server) > 0 },
  { label: '已连接', matches: (server?: McpServer) => !priority(server) && connected(server) },
  { label: '空闲或停用', matches: (server?: McpServer) =>
    !server || (!priority(server) && (server.state === 'idle' || server.state === 'disabled')) },
];

function Workspace({ mcp, sampledAt, settings, catalog, ...actions }: Actions & {
  mcp: Status; sampledAt: number; settings: ConfigTable; catalog: McpCatalog | null;
}) {
  const wide = useMinWidth(860);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState(0);
  const [showAll, setShowAll] = useState(false);
  const workbench = useRef<HTMLDivElement>(null);
  const all = useMemo(() => services(mcp, settings, catalog), [mcp, settings, catalog]);
  const [selection, setSelection] = useState<Selection>({ name: '', tab: 0 });
  const pendingJump = useRef<Selection | null>(null);
  const counts = filters.map(({ matches }) => all.filter(({ runtime }) => matches(runtime)).length);
  const term = query.trim().toLocaleLowerCase();
  const servers = all.filter(({ runtime, name, description, cache }) =>
    filters[filter].matches(runtime) && (!term ||
      [name, description, name === actions.permissions?.server ? 'Peekaboo 系统权限' : '']
        .some((field) => field?.toLocaleLowerCase().includes(term)) ||
      cache?.tools.some((tool) => [tool.name, tool.title, tool.description]
        .some((field) => field?.toLocaleLowerCase().includes(term)))));
  const selected = servers.find(({ name }) => name === selection.name) ?? servers[0];
  const visible = showAll ? servers : servers.slice(0, 6);
  const changeFilter = (index: number) => { setFilter(index); setShowAll(false); };
  const selectionFor = (name: string): Selection => selection.name === name ? selection : { name, tab: 0 };
  const props = (service: McpService): ServiceProps => ({
    service, mcp, sampledAt, ...actions, catalogStatus: catalog?.status ?? 'missing',
    selection: selectionFor(service.name), select: setSelection,
  });
  // A repeated jump must also clear local tool filters and reopen a collapsed card.
  const key = (service: McpService) => service.name + ':' + (selection.name === service.name ? selection.jump ?? 0 : 0);

  // Keep the wide rail's implicit selection visible when switching to cards.
  const selectedIndex = servers.indexOf(selected);
  useLayoutEffect(() => {
    if (!wide || !selected) return;
    if (selected.name !== selection.name) setSelection({ name: selected.name, tab: 0 });
    if (selectedIndex >= 6) setShowAll(true);
  }, [wide, selected, selectedIndex, selection.name]);

  useLayoutEffect(() => {
    if (selection !== pendingJump.current || !catalog) return;
    pendingJump.current = null;
    const work = workbench.current;
    const row = work?.querySelector<HTMLElement>('[aria-current="true"], .server-card[data-target]');
    row?.scrollIntoView?.({ block: 'nearest' });
    const tool = work?.querySelector<HTMLElement>('[data-mcp-tool][aria-expanded="true"]');
    tool?.focus({ preventScroll: true });
    (tool ?? row)?.scrollIntoView?.({ block: tool ? 'center' : 'start' });
  }, [selection, catalog]);

  return <>
    <div className="mcp-toolbar">
      <div className="row-heading wrap mcp-health">
        <span>{mcp.enabled_servers} 台已启用 · {mcp.configured} 台已配置</span>
      </div>
      <div className="mcp-filters" role="group" aria-label="筛选服务器">
        {filters.map(({ label }, index) => <button key={label} aria-pressed={filter === index}
          onClick={() => changeFilter(index)}>
          {index === 1 && counts[1] > 0 && <i className="health-dot warning" aria-hidden="true" />}
          {label}<span>{counts[index]}</span>
        </button>)}
      </div>
      <label className="search-input"><Icon name="search" />
        <input type="search" aria-label="搜索服务器" placeholder="搜索服务器名称、描述或工具" value={query}
          onChange={(event) => { setQuery(event.target.value); setShowAll(false); }} /></label>
    </div>
    {!selected ? <Empty>{term || filter ? '没有匹配的服务器。' : '没有已启用的 MCP 服务器。'}</Empty>
      : wide ? <div className="surface mcp-workbench" ref={workbench}>
        <nav className="mcp-rail" aria-label="MCP 服务器">
          {servers.map((service, index) => <div key={service.name}>
            {!service.runtime && (!index || servers[index - 1].runtime) && <h3>已停用的服务器</h3>}
            <RailItem service={service} current={selected === service} select={() => setSelection(selectionFor(service.name))} />
          </div>)}
        </nav>
        <Inspector key={key(selected)} {...props(selected)} />
      </div> : <>
        <div className="mcp-compact" ref={workbench}>
          {visible.map((service) => <CompactServer key={key(service)} selected={selection.name === service.name} {...props(service)} />)}
        </div>
        {servers.length > 6 && <button type="button" className="button quiet show-servers" aria-expanded={showAll}
          onClick={() => setShowAll(!showAll)}>{showAll ? '收起服务器列表' : `查看全部 ${servers.length} 台服务器`}</button>}
      </>}
    <section className="surface settings-group mcp-mounted">
      <div className="row-heading"><h2>当前对话已加载的工具</h2><Badge>{mcp.mounted.length}</Badge></div>
      {mcp.mounted.length ? <div className="tags">{mcp.mounted.map((fullName) => {
        const service = all.find(({ name }) => fullName.startsWith(name + '__'));
        return <button className="chip" key={fullName} disabled={!service} onClick={() => {
          if (!service) return;
          setQuery('');
          setFilter(0);
          setShowAll(all.indexOf(service) >= 6);
          const jump: Selection = { name: service.name, tab: 0, expanded: fullName.slice(service.name.length + 2),
            jump: (selection.jump ?? 0) + 1 };
          pendingJump.current = jump;
          setSelection(jump);
        }}><code>{fullName}</code><Icon name="arrow" /></button>;
      })}</div> : <p className="meta">当前没有已加载的工具。</p>}
    </section>
  </>;
}

/** Inspect local capabilities and manage the current conversation's MCP access. */
export function McpScreen({ notify, actions, ...controls }: Actions & { notify: Notify; actions: HTMLElement | null }) {
  const status = useResource(loadStatus, 10_000);
  const mcp = status.data?.enabled ? status.data : null;
  const settings = useResource(loadSettings, undefined, !!mcp);
  // A status poll is cheap. Only reread the catalog on discovery changes or explicit refresh.
  const stamp = JSON.stringify(mcp?.servers.map(({ name, cached_at }) => [name, cached_at]));
  const loadCatalog = useMemo(() => () => api.mcpCatalog().catch((): McpCatalog =>
    ({ status: 'unavailable', servers: {} })), [stamp]);
  const catalog = useResource(loadCatalog, undefined, !!mcp);
  const [confirmation, setConfirmation] = useState<{ key?: string } | null>(null);
  const [revoking, setRevoking] = useState(false);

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

  return <section className="pane-scroll mcp-pane" aria-label="MCP 状态">
    <HeaderActions target={actions}>
      <button className="button quiet icon-button" title="配置 MCP 服务器" aria-label="配置 MCP 服务器"
        onClick={() => controls.configure()}><Icon name="settings" /></button>
      <button className="button" disabled={status.loading} onClick={() => {
        void status.refresh();
        if (mcp) { void catalog.refresh(); void settings.refresh(); }
      }}><Icon name="refresh" />刷新</button>
    </HeaderActions>
    <ErrorLine>{status.error}</ErrorLine>
    {status.loading && !status.data && <Empty loading>载入 MCP 状态…</Empty>}
    {status.data && !status.data.enabled && <div className="surface work-empty mcp-empty">
      <Icon name="mcp" /><h2>MCP 尚未启用</h2>
      <p>接入服务器，让 Cortana 在对话中使用笔记、日历等工具和资源。</p>
      <button className="button primary" onClick={() => controls.configure()}>配置服务器</button>
    </div>}
    {mcp && <div className="mcp-content">
      <Workspace {...controls} mcp={mcp} sampledAt={mcp.sampledAt} settings={settings.data ?? {}} catalog={catalog.data} />
      <section className="surface settings-group mcp-grants">
        <div className="row-heading"><h2 className="grow">已保存的授权</h2>
          <button className="button quiet danger-text" disabled={revoking || (!mcp.approvals.length && !mcp.sites.length)}
            onClick={() => setConfirmation({})}>撤销全部</button></div>
        {([
          ['工具与资源', 'shield', mcp.approvals], ['网站', 'external', mcp.sites],
        ] as const).map(([title, icon, keys]) => <div className="approval-group" key={title}>
          <h3 className="row-heading"><Icon name={icon} />{title}<Badge>{keys.length}</Badge></h3>
          {keys.map((key) => <div className="approval-row" key={key}>
            <code>{key}</code><button className="button quiet danger-text" disabled={revoking}
              onClick={() => setConfirmation({ key })}>撤销</button>
          </div>)}
        </div>)}
      </section>
      <section className="surface settings-group mcp-prompts"><Prompts mcp={mcp} command={controls.command} /></section>
    </div>}
    {confirmation && <Confirm title={confirmation.key ? '撤销这项授权？' : '撤销全部保存的授权？'}
      action={confirmation.key ? '撤销授权' : '撤销全部'} onCancel={() => setConfirmation(null)} onConfirm={() => void revoke(confirmation)}>
      {confirmation.key || '这会移除保存的工具、资源和网站授权。'}
    </Confirm>}
  </section>;
}
