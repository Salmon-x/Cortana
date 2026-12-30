import { isWindows, revealLabel } from './platform';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { FilePreview } from '../shared/desktop.js';
import { relativeFileLink } from '../shared/local-files.js';
import { api } from './api';
import { CopyButton, Icon, Markdown, useMinWidth, type IconName, type Notify, type OpenLocalFile } from './components';
import { errorText, fileSize } from './format';

type Location = { target: string; fragment?: string; basePath?: string };
type ViewerState = {
  location: Location;
  backStack: Location[];
  mode: 'preview' | 'source';
  expanded: boolean;
  preview?: FilePreview;
  error?: string;
};

function revoke(token?: string) {
  if (token) void api.closeFilePreview(token).catch(() => {});
}

/** Keep navigation and session ownership in App, independent of the layout of the viewer. */
export function useFileViewer() {
  const [state, setState] = useState<ViewerState | null>(null);
  const wide = useMinWidth(1060);
  const sequence = useRef(0);
  const token = useRef<string | undefined>(undefined);

  const release = useCallback(() => {
    sequence.current++;
    revoke(token.current);
    token.current = undefined;
  }, []);
  const close = useCallback(() => {
    release();
    setState(null);
  }, [release]);

  useEffect(() => release, [release]);

  const load = useCallback(async (location: Location, backStack: Location[], mode: ViewerState['mode'] = 'preview') => {
    release();
    const id = sequence.current;
    setState((prev) => ({ location, backStack, mode, expanded: prev?.expanded ?? false }));
    try {
      const preview = await api.previewFile(location.target, location.basePath);
      const next = 'token' in preview ? preview.token : undefined;
      if (sequence.current !== id) return revoke(next);
      token.current = next;
      setState((prev) => prev && { ...prev, preview, location: { target: preview.path, fragment: location.fragment } });
    } catch (error) {
      if (sequence.current === id) setState((prev) => prev && { ...prev, error: errorText(error) });
    }
  }, [release]);

  const open: OpenLocalFile = useCallback((target, fragment) => {
    void load({ target, fragment }, []);
  }, [load]);
  const follow = (next: Location) => {
    if (!state) return;
    const same = !next.target || next.target === state.preview?.path;
    if (same && next.fragment) {
      setState({ ...state, location: { ...state.location, fragment: next.fragment } });
      return;
    }
    void load(next, same ? state.backStack : [...state.backStack, state.location]);
  };
  return {
    state, wide, open, close, follow,
    refresh: () => state && void load(state.location, state.backStack, state.mode),
    back: () => {
      const previous = state?.backStack.at(-1);
      if (state && previous) void load(previous, state.backStack.slice(0, -1));
    },
    toggleExpanded: () => state && setState({ ...state, expanded: !state.expanded }),
    setMode: (mode: ViewerState['mode']) => state && setState({ ...state, mode }),
  };
}

const kinds = { markdown: 'Markdown', html: 'HTML', image: '图片', text: '文本', unsupported: '文件' };
const reasons = {
  directory: isWindows ? '这是一个文件夹，可以在文件资源管理器中查看。' : '这是一个文件夹，可以在访达中查看。',
  'too-large': '文件超过预览大小限制，可以用默认应用打开。',
  binary: '暂不支持预览此文件格式，可以用默认应用打开。',
};

function ToolbarButton({ icon, label, onClick }: { icon: IconName; label: string; onClick: () => void }) {
  return <button type="button" className="button quiet icon-button" aria-label={label} title={label} onClick={onClick}>
    <Icon name={icon} />
  </button>;
}

function Source({ text }: { text: string | null }) {
  return text === null ? <p className="empty-state file-status">文件超过 2 MiB，未加载源码。</p>
    : <section className="file-source">
      <CopyButton text={text} label="复制全文" />
      <pre tabIndex={0}>{text}</pre>
    </section>;
}

function ImagePreview({ url, name, retry }: { url: string; name: string; retry: () => void }) {
  const [actual, setActual] = useState(false);
  const [failed, setFailed] = useState(false);
  if (failed) return <div className="file-status" role="alert">无法显示这张图片。
    <button type="button" className="button" onClick={retry}>重试</button>
  </div>;
  return <div className={'file-image' + (actual ? ' actual' : '')}>
    <button type="button" aria-label={actual ? '适应窗口' : '原始大小'} onClick={() => setActual(!actual)}>
      <img src={url} alt={name} onError={() => setFailed(true)} />
    </button>
  </div>;
}

/** A single stable aside hosts the preview in both split and full-width layouts. */
export function FileViewer({ viewer, canDock, notify }: {
  viewer: ReturnType<typeof useFileViewer>; canDock: boolean; notify: Notify;
}) {
  const { state, close, refresh, follow, back, setMode, toggleExpanded } = viewer;
  const aside = useRef<HTMLElement>(null);
  const open = !!state;
  const docked = canDock && !state?.expanded;
  useLayoutEffect(() => {
    if (open && !docked) aside.current?.focus({ preventScroll: true });
  }, [docked, open]);
  if (!state) return null;
  const { preview, error, location, mode, backStack } = state;
  const path = preview?.path ?? location.target;
  const directory = preview?.kind === 'unsupported' && preview.reason === 'directory';
  const run = (action: Promise<void>) => action.catch((error) => notify(errorText(error), true));
  const copy = () => void run(api.copy(path).then(() => notify('已复制文件路径')));
  const external = () => void run(api.openLocalFile(path));
  const reveal = () => void run(api.revealLocalFile(path));
  const name = preview?.name || path.split(/[\\/]/).at(-1) || path;

  const content = () => {
    if (error) return <div className="file-status" role="alert"><h2>无法打开文件</h2>
      <p>{error}</p><button className="button" onClick={refresh}>重试</button>
    </div>;
    if (!preview) return <p className="file-status" role="status">正在读取文件…</p>;
    switch (preview.kind) {
      case 'markdown':
        return mode === 'source' ? <Source text={preview.text} />
          : <section className="file-markdown" key={preview.token}>
            <Markdown text={preview.text} assetBaseUrl={preview.assetBaseUrl} fragment={location.fragment}
              onLocalFile={(target, fragment) => follow({ target, fragment })}
              onRelative={(href) => {
                const file = relativeFileLink(href);
                if (file) follow({ target: file.path, fragment: file.fragment, basePath: path });
              }} />
          </section>;
      case 'html':
        return mode === 'source' ? <Source text={preview.source} />
          : <iframe className="file-html-frame" title={preview.name} src={preview.previewUrl}
            sandbox="allow-scripts" referrerPolicy="no-referrer" />;
      case 'image':
        return <ImagePreview key={preview.token} url={preview.previewUrl} name={name} retry={refresh} />;
      case 'text':
        return <Source text={preview.text} />;
      case 'unsupported':
        return <section className="file-status">
          <Icon name={directory ? 'folder' : 'file'} /><h2>{name}</h2>
          <p>{reasons[preview.reason]}</p><p className="meta path">{path} · {fileSize(preview.size)}</p>
          <div className="actions">
            {!directory && <button className="button primary" onClick={external}>用默认应用打开</button>}
            <button className={directory ? 'button primary' : 'button'} onClick={reveal}>{revealLabel}</button>
            <button className="button" onClick={copy}>复制路径</button>
          </div>
        </section>;
    }
  };

  return <aside ref={aside} className={'file-viewer ' + (docked ? 'docked' : 'overlay')} aria-label="文件预览" tabIndex={-1}>
    <header className="file-toolbar">
      {backStack.length > 0 && <button className="button quiet file-back" onClick={back}><Icon name="back" />返回</button>}
      <div className="file-heading">
        <h2 title={path}>{name}</h2>
        <div className="file-meta">
          <button className="file-path" title={path} aria-label="复制路径" onClick={copy}>
            <span>{preview?.displayPath ?? path}</span><Icon name="copy" />
          </button>
          {preview && <span className="file-size">{directory ? '文件夹' : kinds[preview.kind]} · {fileSize(preview.size)}</span>}
        </div>
      </div>
      {(preview?.kind === 'html' || preview?.kind === 'markdown') && <div className="file-modes" role="group" aria-label="显示模式">
        <button aria-pressed={mode === 'preview'} onClick={() => setMode('preview')}>预览</button>
        <button aria-pressed={mode === 'source'} onClick={() => setMode('source')}>{preview.kind === 'html' ? '源码' : '原文'}</button>
      </div>}
      <div className="toolbar-group file-actions" role="group" aria-label="文件操作">
        <ToolbarButton label="刷新" icon="refresh" onClick={refresh} />
        {preview && !directory && <ToolbarButton label="用默认应用打开" icon="external" onClick={external} />}
        {preview && <ToolbarButton label={revealLabel} icon="folder" onClick={reveal} />}
        {canDock && <ToolbarButton label={docked ? '全宽预览' : '分栏预览'} icon={docked ? 'expand' : 'panelRight'} onClick={toggleExpanded} />}
      </div>
      <ToolbarButton label="关闭预览" icon="close" onClick={close} />
    </header>
    {content()}
  </aside>;
}
