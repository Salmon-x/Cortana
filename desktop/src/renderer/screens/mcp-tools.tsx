import { Fragment, useState } from 'react';
import type { ConfigTable, McpCatalog, McpCatalogServer, McpCatalogTool } from '../../shared/desktop.js';
import type { McpServer, McpStatus } from '../../shared/protocol.js';
import { Badge, CopyButton, Icon } from '../components';
import { tableAt } from '../configuration';

/** A configured service may be disabled and therefore absent from runtime status. */
export interface McpService {
  name: string;
  description: string | null;
  transport: string;
  runtime?: McpServer;
  config?: ConfigTable;
  cache?: McpCatalogServer;
}

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item) => typeof item === 'string') : [];
}

function protectedKeys(config: ConfigTable) {
  return ['env', 'headers'].flatMap((group) => Object.keys(tableAt(config, [group])).map((name) => ({ group, name })));
}

// Credential flags and values may be separate arguments. Inspect and hide the entire group.
function sensitive(item: unknown) {
  if (item === null) return true;
  if (typeof item !== 'string') return false;
  return /sk-[a-z0-9]+|gh[pousr]_[a-z0-9]+|xox[bap]-[a-z0-9]+|\b(?:basic|bearer)\s|:\/\/.*[?@#]|\$\{[^}]+:-/i.test(item)
    || /(?:^|[-_\s"'])(?:token|api[-_]?key|password|passwd|secret|authorization|auth|credentials?|private[-_]?key|cookie|key)(?:[=:\s"']|$)/i.test(item);
}

function hiddenArgs(config: ConfigTable) {
  if (!Array.isArray(config.args)) return config.args === null;
  return config.args.length > 0 && (sensitive(config.command) || config.args.includes(null)
    || sensitive(strings(config.args).join(' ')));
}

function policy(config?: ConfigTable) {
  if (!config) return '配置不可用';
  if (config.approval === 'allow') return '默认允许';
  return config.trust_read_only === false ? '默认询问' : '默认询问 · 信任限定范围的只读工具';
}

/** Describe the default policy without inferring a grant for a particular call. */
export function ServerPolicy({ config }: { config?: ConfigTable }) {
  const hidden = config && (protectedKeys(config).length > 0 || hiddenArgs(config)
    || [config.command, config.cwd, config.url].some(sensitive));
  return <>
    <span>{policy(config)}</span>
    {hidden && <span className="mcp-protected"><Icon name="lock" />含隐藏凭据</span>}
  </>;
}

/** Show only display fields from the redacted settings snapshot. */
export function ServerConfig({ service }: { service: McpService }) {
  const { config, cache, transport } = service;
  const keys = config ? protectedKeys(config) : [];
  const protectedLabel = <Badge><Icon name="lock" />已设置 · 不回显</Badge>;
  const value = (item: unknown) => sensitive(item) ? protectedLabel : typeof item === 'string' ? item : '—';
  return <div className="mcp-config">
    <h3>连接与工具</h3>
    {config ? <dl className="mcp-properties">
      {transport === 'stdio' ? <>
        <dt>启动命令</dt><dd>{value(config.command)}</dd>
        <dt>参数</dt><dd>{hiddenArgs(config) ? protectedLabel : strings(config.args).join(' ') || '无'}</dd>
        <dt>工作目录</dt><dd>{config.cwd === undefined ? '沿用当前目录' : value(config.cwd)}</dd>
      </> : <><dt>服务器地址</dt><dd>{value(config.url)}</dd></>}
      <dt>按需加载</dt><dd>{config.mount === true ? '开启' : '关闭'}</dd>
      <dt>仅包含</dt><dd>{strings(config.include).join('、') || '不限'}</dd>
      <dt>排除</dt><dd>{strings(config.exclude).join('、') || '无'}</dd>
      <dt>工具上限</dt><dd>{typeof config.max_tools === 'number' ? config.max_tools : 100}</dd>
      <dt>常驻工具</dt><dd>{strings(config.always_load).join('、') || '无'}</dd>
      {keys.map(({ group, name }) => <Fragment key={group + ':' + name}>
        <dt>{group === 'env' ? '环境变量' : '请求头'}</dt>
        <dd><code>{name}</code> {protectedLabel}</dd>
      </Fragment>)}
    </dl> : <p className="meta">暂时无法读取本地配置。</p>}
    {cache?.instructions && <section><h3>服务器说明</h3><p className="mcp-description">{cache.instructions}</p></section>}
    <section><h3>资源模板</h3>
      {cache?.resource_templates.length ? cache.resource_templates.map((template) =>
        <div className="mcp-template" key={template.uriTemplate}>
          <strong>{template.name}</strong> {template.mimeType && <Badge>{template.mimeType}</Badge>}
          <code>{template.uriTemplate}</code>{template.description && <p className="meta">{template.description}</p>}
        </div>) : <p className="meta">{cache?.has_resources || service.runtime?.has_resources
          ? '服务器提供资源，暂无缓存的模板。' : '暂无资源模板。'}</p>}
    </section>
  </div>;
}

function ToolDetail({ tool, fullName, approved, config }: {
  tool: McpCatalogTool; fullName: string; approved: boolean; config?: ConfigTable;
}) {
  const hints = tool.annotations;
  const notes = [
    hints?.readOnlyHint === true ? '只读取数据' : hints?.readOnlyHint === false ? '可能修改数据' : '',
    hints?.destructiveHint === true ? '可能删除或覆盖数据' : hints?.destructiveHint === false ? '无破坏性操作' : '',
    hints?.openWorldHint === true ? '可能访问外部网络' : hints?.openWorldHint === false ? '仅访问限定范围' : '',
    hints?.idempotentHint === true ? '重复调用效果相同' : hints?.idempotentHint === false ? '重复调用可能产生额外影响' : '',
  ].filter(Boolean);
  return <div className="mcp-tool-detail">
    <div className="row-heading"><code className="grow">{fullName}</code><CopyButton text={fullName} label="复制工具名" /></div>
    {tool.description && <p className="mcp-description">{tool.description}</p>}
    {tool.parameters.length ? <table>
      <thead><tr><th>参数名</th><th>类型</th><th>必填</th><th>说明</th></tr></thead>
      <tbody>{tool.parameters.map((param) => <tr key={param.name}>
        <th scope="row"><code>{param.name}</code></th><td>{param.type}</td>
        <td>{param.required ? '是' : '否'}</td><td>{param.description || '—'}</td>
      </tr>)}</tbody>
    </table> : <p className="meta">未列出参数。</p>}
    <p className="meta">{notes.length ? '服务器声明（非授权）：' + notes.join('，') : '服务器未提供行为声明。'}</p>
    <p className="meta">授权状态：{approved ? '已保存工具授权（调用时无需再次确认）'
      : '未单独保存授权（调用时按服务器策略「' + policy(config) + '」决定是否询问，服务器声明不构成独立授权）'}</p>
  </div>;
}

const filters = ['全部', '已加载', '声明只读', '需谨慎'] as const;
const hintTitle = '由 MCP 服务器自行声明，不代表已授予权限';

/** Compare the local projection with the runtime snapshot used to render this server. */
export function catalogState({ cache, runtime: server }: McpService, sampledAt: number) {
  const total = server?.tools_total;
  const incomplete = !!cache && (cache.truncated || (total != null && cache.tools.length < total));
  const mismatch = !!server && cache?.fetched_at != null && server.cached_at !== cache.fetched_at;
  const stale = !!cache && (server?.expired || server?.changed || (cache.expires_at != null && cache.expires_at <= sampledAt));
  const filtered = !!cache && !incomplete && server != null && total != null && server.tools < total;
  const count = incomplete && total != null ? cache.tools.length + '/' + total : cache?.tools.length ?? server?.tools;
  return { count, incomplete, mismatch, stale, filtered, warning: incomplete || stale || mismatch };
}

function CatalogBanner({ service, status, state }: {
  service: McpService; status: McpCatalog['status']; state: ReturnType<typeof catalogState>;
}) {
  const { cache, runtime } = service;
  const reasons: string[] = [];
  if (status === 'unavailable') {
    reasons.push('本地目录缓存无法读取或超出读取限制。');
  } else if (cache && (state.warning || state.filtered)) {
    if (state.incomplete) reasons.push('目录不完整');
    if (state.mismatch) reasons.push('本地缓存时间与运行时不一致');
    if (state.stale) reasons.push(runtime?.changed ? '服务器目录已变更，缓存待刷新' : '缓存已过期');
    if (state.filtered) reasons.push('运行时已按 include / exclude / max_tools 等规则筛选');
    if (cache.truncated) {
      reasons.push('本地展示 ' + cache.tools.length + ' / ' + cache.tools_total_in_cache + ' 个缓存工具（超出显示上限）');
    } else if (state.incomplete && runtime) {
      reasons.push('本地缓存仅含 ' + cache.tools.length + ' / ' + runtime.tools_total + ' 个工具');
    } else {
      reasons.push('本地缓存 ' + cache.tools.length + ' 个工具');
    }
    if (runtime) reasons.push('运行时可用 ' + runtime.tools + ' / ' + runtime.tools_total + ' 个');
  }
  if (!reasons.length) return null;
  const warning = status === 'unavailable' || state.warning;
  return <aside className="mcp-catalog-banner" data-tone={warning ? 'warning' : 'info'} role="status">
    {warning && <Icon name="attention" />}{reasons.join(' · ')}
  </aside>;
}

/** Browse cached tools without calling a server or changing any grants. */
export function Tools({ service, mcp, catalogStatus, sampledAt, expanded, setExpanded, compact }: {
  service: McpService; mcp: Extract<McpStatus, { enabled: true }>; compact?: boolean;
  catalogStatus: McpCatalog['status']; sampledAt: number;
  expanded?: string; setExpanded: (name?: string) => void;
}) {
  const [filter, setFilter] = useState<string>('全部');
  const [query, setQuery] = useState('');
  const prefix = service.name + '__';
  const mounted = mcp.mounted.filter((key) => key.startsWith(prefix));
  const approvals = mcp.approvals.filter((key) => key.startsWith(prefix) || key.startsWith(service.name + '@'));
  const resident = strings(service.config?.always_load);
  const tools = service.cache?.tools ?? [];
  const term = query.trim().toLocaleLowerCase();
  const server = service.runtime;

  const state = catalogState(service, sampledAt);
  const banner = <CatalogBanner service={service} status={catalogStatus} state={state} />;
  if (!tools.length) return <div className="mcp-cold">
    {banner}
    {server && !service.cache && <strong>运行时可用 {server.tools} / {server.tools_total} 个工具</strong>}
    {catalogStatus !== 'unavailable' && !state.incomplete && <p className="meta">{service.cache
      ? '缓存中没有工具。' : '暂无本地目录。服务器完成发现后，这里会展示工具说明与参数结构。'}</p>}
    {mounted.length > 0 && <div className="tags">已加载{mounted.map((key) =>
      <code key={key} className="chip">{key.slice(prefix.length)}</code>)}</div>}
    {approvals.length > 0 && <div className="tags">已保存授权{approvals.map((key) =>
      <code key={key} className="chip">{key.startsWith(prefix) ? key.slice(prefix.length) : key.slice(service.name.length + 1)}</code>)}</div>}
  </div>;

  const visible = tools.filter((tool) => {
    if (term && ![tool.name, tool.title, tool.description].some((text) => text?.toLocaleLowerCase().includes(term))) return false;
    const hints = tool.annotations;
    if (filter === '已加载') return mounted.includes(prefix + tool.name);
    if (filter === '声明只读') return hints?.readOnlyHint;
    if (filter === '需谨慎') return !hints?.readOnlyHint || hints.destructiveHint || hints.openWorldHint;
    return true;
  });
  return <div className={compact ? 'mcp-tools compact' : 'mcp-tools'}>
    {banner}
    <div className="mcp-tool-filters">
      <label className="search-input"><Icon name="search" />
        <input type="search" aria-label="搜索工具" placeholder="搜索工具" value={query} onChange={(event) => setQuery(event.target.value)} />
      </label>
      <div className="mcp-filters" role="group" aria-label="筛选工具">{filters.map((label) =>
        <button key={label} aria-pressed={filter === label} onClick={() => setFilter(label)}>{label}</button>)}</div>
    </div>
    {!visible.length && <p className="meta">没有匹配的工具。</p>}
    <div className="mcp-tool-list">
      {visible.map((tool) => {
        const name = prefix + tool.name;
        const hints = tool.annotations;
        const open = expanded === tool.name;
        const approved = approvals.includes(name);
        return <div className="mcp-tool" key={tool.name}>
          <button className="mcp-tool-row" data-mcp-tool={tool.name} aria-expanded={open}
            onClick={() => setExpanded(open ? undefined : tool.name)}>
            <span className="mcp-tool-title"><code title={tool.name}>{tool.name}</code>
              {tool.title && <span>{tool.title}</span>}</span>
            <span className="tags">
              {mounted.includes(name) && <Badge tone="accent">已加载</Badge>}
              {resident.includes(tool.name) && <Badge>常驻</Badge>}
              {approved && <Badge>已保存授权</Badge>}
              {hints?.readOnlyHint && <span className="badge hint" title={hintTitle}>声明只读</span>}
              {hints?.destructiveHint && <span className="badge hint" title={hintTitle}>声明高风险</span>}
              {hints?.openWorldHint && <span className="badge hint" title={hintTitle}>声明联网</span>}
            </span>
            <Icon name="down" />
            {!open && tool.description && <span className="meta">{tool.description}</span>}
          </button>
          {open && <ToolDetail tool={tool} fullName={name} approved={approved} config={service.config} />}
        </div>;
      })}
    </div>
  </div>;
}
