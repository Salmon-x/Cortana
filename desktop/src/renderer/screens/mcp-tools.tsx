import { Fragment, useLayoutEffect, useRef, useState } from 'react';
import type { ConfigTable, McpCatalogServer, McpCatalogTool } from '../../shared/desktop.js';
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

/** Describe the default policy without inferring a grant for a particular call. */
export function ServerPolicy({ config }: { config?: ConfigTable }) {
  if (!config) return '配置不可用';
  return <>
    <span>{config.approval === 'allow' ? '默认允许' : '写入询问'}
      {config.trust_read_only !== false && config.approval !== 'allow' && ' · 只读直通'}</span>
    {!!protectedKeys(config).length && <span className="mcp-protected"><Icon name="lock" />已保护</span>}
  </>;
}

/** Show only display fields from the redacted settings snapshot. */
export function ServerConfig({ service, edit }: { service: McpService; edit?: () => void }) {
  const { config, cache, transport } = service;
  const keys = config ? protectedKeys(config) : [];
  const protectedLabel = <Badge><Icon name="lock" />已保护 · 已设置</Badge>;
  const args = strings(config?.args);
  // Null is the editor's stored-secret marker. Also keep credential-bearing URLs and argument groups private.
  const sensitive = (item: string) => /:\/\/.*[?@#]|\$\{[^}]+:-|\bbearer\s|(?:^|[-_])(token|api[-_]?key|password|secret|authorization)(?:[=:\s]|$)/i.test(item);
  const value = (item: unknown) => item === null || (typeof item === 'string' && sensitive(item))
    ? protectedLabel : typeof item === 'string' ? item : '—';
  return <div className="mcp-config">
    <div className="row-heading wrap"><h3 className="grow">连接与工具</h3>
      {edit && <button className="button" onClick={edit}><Icon name="edit" />编辑完整配置</button>}
    </div>
    {config ? <dl className="mcp-properties">
      {transport === 'stdio' ? <>
        <dt>启动命令</dt><dd>{value(config.command)}</dd>
        <dt>参数</dt><dd>{config.args === null || args.some(sensitive) ? protectedLabel : args.join(' ') || '无'}</dd>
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

function ToolDetail({ tool, fullName }: { tool: McpCatalogTool; fullName: string }) {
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
    <p className="meta">{notes.length ? '服务器标注 · ' + notes.join('，') : '服务器未提供安全标注。'}</p>
  </div>;
}

const filters = ['全部', '已加载', '只读', '需谨慎'] as const;

/** Browse cached tools without calling a server or changing any grants. */
export function Tools({ service, mcp, target, compact = false }: {
  service: McpService; mcp: Extract<McpStatus, { enabled: true }>; target?: string; compact?: boolean;
}) {
  const [filter, setFilter] = useState<string>('全部');
  const [query, setQuery] = useState('');
  const [expanded, setExpanded] = useState(target);
  const targetRow = useRef<HTMLButtonElement>(null);
  const prefix = service.name + '__';
  const mounted = mcp.mounted.filter((key) => key.startsWith(prefix));
  const approvals = mcp.approvals.filter((key) => key.startsWith(prefix) || key.startsWith(service.name + '@'));
  const resident = strings(service.config?.always_load);
  const tools = service.cache?.tools ?? [];
  const term = query.trim().toLocaleLowerCase();
  const server = service.runtime;

  useLayoutEffect(() => {
    if (!target) return;
    targetRow.current?.focus({ preventScroll: true });
    targetRow.current?.scrollIntoView?.({ block: 'center' });
  }, [target]);

  if (!tools.length) return <div className="mcp-cold">
    {server && <strong>{server.tools} / {server.tools_total} 个工具</strong>}
    <p className="meta">{service.cache ? '缓存中没有工具。' : '首次调用或刷新目录后，这里会展示该服务器的工具说明与参数结构。'}</p>
    {mounted.length > 0 && <div className="tags">已加载{mounted.map((key) =>
      <code key={key} className="chip">{key.slice(prefix.length)}</code>)}</div>}
    {approvals.length > 0 && <div className="tags">已授权{approvals.map((key) =>
      <code key={key} className="chip">{key.startsWith(prefix) ? key.slice(prefix.length) : key.slice(service.name.length + 1)}</code>)}</div>}
  </div>;

  const visible = tools.filter((tool) => {
    if (term && ![tool.name, tool.title, tool.description].some((text) => text?.toLocaleLowerCase().includes(term))) return false;
    const hints = tool.annotations;
    if (filter === '已加载') return mounted.includes(prefix + tool.name);
    if (filter === '只读') return hints?.readOnlyHint;
    if (filter === '需谨慎') return !hints?.readOnlyHint || hints.destructiveHint || hints.openWorldHint;
    return true;
  });
  return <div className={compact ? 'mcp-tools compact' : 'mcp-tools'}>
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
        return <div className="mcp-tool" key={tool.name}>
          <button className="mcp-tool-row" data-mcp-tool={tool.name} aria-expanded={open}
            ref={target === tool.name ? targetRow : undefined} onClick={() => setExpanded(open ? undefined : tool.name)}>
            <span className="mcp-tool-title"><code title={tool.name}>{tool.name}</code>
              {tool.title && <span>{tool.title}</span>}</span>
            <span className="tags">
              {mounted.includes(name) && <Badge tone="accent">已加载</Badge>}
              {resident.includes(tool.name) && <Badge>常驻</Badge>}
              {hints?.readOnlyHint && <Badge tone="accent">只读</Badge>}
              {hints?.destructiveHint && <Badge tone="danger">高风险</Badge>}
              {hints?.openWorldHint && <Badge tone="warning">联网</Badge>}
              {approvals.includes(name) && <Badge>已授权</Badge>}
            </span>
            <Icon name="down" />
            {!open && tool.description && <span className="meta">{tool.description}</span>}
          </button>
          {open && <ToolDetail tool={tool} fullName={name} />}
        </div>;
      })}
    </div>
  </div>;
}
