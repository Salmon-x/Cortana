import { execFileSync } from 'node:child_process';
import { constants, existsSync } from 'node:fs';
import { access, appendFile, mkdir, readFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron, expect, test, type ElectronApplication, type Page } from '@playwright/test';
import { modelName, turns } from './mock-openai.mjs';
import { createRealFixture, releaseBinary, releaseMissing, running } from './real-fixture.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const packageApp = process.env.CORTANA_PACKAGE_APP ? resolve(process.env.CORTANA_PACKAGE_APP) : '';
const screenshotDir = process.env.CORTANA_BYPASS_SCREENSHOT_DIR ? resolve(process.env.CORTANA_BYPASS_SCREENSHOT_DIR) : '';

const menuTrigger = (page: Page) => page.getByRole('button', { name: '功能菜单', exact: true });
const nav = (page: Page, name: string) => page.getByRole('navigation', { name: '功能导航' }).getByRole('button', { name, exact: true });
const composer = (page: Page) => page.getByRole('textbox', { name: '消息', exact: true });
const approvals = (page: Page) => page.getByRole('complementary', { name: '右侧活动栏' })
  .getByRole('region', { name: '待确认', exact: true });
const inline = (page: Page) => page.locator('.chat-scroll');

async function openView(page: Page, label: string) {
  await menuTrigger(page).click();
  await nav(page, label).click();
}

async function send(page: Page, text: string) {
  await composer(page).fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

async function readBackendPid(page: Page) {
  const pid = page.getByText(/^PID \d+$/);
  await expect(pid).toBeVisible();
  return Number((await pid.textContent())!.slice(4));
}

async function capture(page: Page, name: string) {
  if (!screenshotDir) return;
  await mkdir(screenshotDir, { recursive: true });
  await page.evaluate(async () => { await document.fonts.ready; });
  await page.screenshot({ path: join(screenshotDir, name) });
}

function readShellAuditEvents(dbPath: string) {
  const raw = execFileSync('/usr/bin/sqlite3', [
    dbPath,
    "SELECT payload FROM entries WHERE kind = 'event' AND json_extract(payload, '$.name') = 'shell' ORDER BY seq;",
  ], { encoding: 'utf8', timeout: 5000 }).trim();
  if (!raw) return [] as Array<{ name: string; data?: Record<string, unknown> }>;
  return raw.split('\n').map((line) => JSON.parse(line) as { name: string; data?: Record<string, unknown> });
}

function processTree(pid: number) {
  const tree = [pid];
  try {
    const rows = execFileSync('/bin/ps', ['-ax', '-o', 'pid=', '-o', 'ppid='], { encoding: 'utf8', timeout: 2000 })
      .trim().split('\n').map((row) => row.trim().split(/\s+/).map(Number));
    for (const parent of tree) {
      for (const [child, ppid] of rows) if (ppid === parent && child !== parent) tree.push(child);
    }
  } catch (error) {
    if (!['EACCES', 'EPERM'].includes((error as NodeJS.ErrnoException).code ?? '')) throw error;
  }
  return tree;
}

test('global bypass supports legacy configs, bidirectional toggling, preserved policies, and audited runtime execution', async () => {
  const packaged = Boolean(packageApp);
  if (packaged) {
    const packagedBackend = join(packageApp, process.platform === 'win32' ? 'resources/bin/cortana.exe' : 'Contents/Resources/bin/cortana');
    await expect(access(packagedBackend, constants.X_OK)).resolves.toBeUndefined();
  } else {
    test.skip(!existsSync(releaseBinary), releaseMissing);
  }

  const fixture = await createRealFixture();
  // Add [files] approval = "ask" without any bypass key to test legacy config + preserved policies.
  await appendFile(fixture.config, '\n[files]\napproval = "ask"\n');

  let app: ElectronApplication | undefined;
  let page: Page | undefined;
  const pids = new Set<number>();
  const errors: string[] = [];

  try {
    const windowsFlags = process.platform === 'win32'
      ? ['--force-device-scale-factor=1', '--disable-backgrounding-occluded-windows',
          '--disable-renderer-backgrounding', '--disable-features=CalculateNativeWinOcclusion']
      : [];
    app = await _electron.launch({
      executablePath: packaged
        ? join(packageApp, process.platform === 'win32' ? 'Cortana.exe' : 'Contents/MacOS/Cortana')
        : undefined,
      args: packaged ? windowsFlags : [...windowsFlags, resolve(desktop)],
      cwd: desktop,
      chromiumSandbox: true,
      timeout: 15_000,
      env: {
        ...fixture.env,
        CORTANA_DESKTOP_E2E: '1',
        CORTANA_DESKTOP_USER_DATA: join(fixture.root, 'electron'),
        ...(packaged ? {} : { CORTANA_BIN: releaseBinary }),
      },
    });
    app.context().on('console', (message) => { if (message.type() === 'error') errors.push(message.text()); });
    app.context().on('weberror', (error) => errors.push(error.error().message));
    page = await app.firstWindow();
    expect(await app.evaluate(({ BrowserWindow }) => {
      const window = BrowserWindow.getAllWindows()[0];
      return { visible: window.isVisible(), focused: window.isFocused() };
    })).toEqual({ visible: false, focused: false });
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setContentSize(1180, 880));
    await expect(composer(page)).toBeEnabled();

    if (packaged) {
      expect(await app.evaluate(({ app: electronApp }) => ({
        packaged: electronApp.isPackaged,
        override: process.env.CORTANA_BIN ?? null,
      }))).toEqual({ packaged: true, override: null });
    }

    // 1. Legacy config (without bypass key) defaults to OFF.
    await openView(page, '设置');
    await expect(page.getByText('已连接', { exact: true })).toBeVisible();
    await expect(page.getByText(modelName, { exact: true })).toBeVisible();
    const initialPid = await readBackendPid(page);
    pids.add(initialPid);
    const bypassSection = page.locator('.bypass-settings');
    await expect(bypassSection).toBeVisible();
    await expect(bypassSection.getByText('已关闭（默认）', { exact: true })).toBeVisible();
    const toggle = page.getByRole('switch', { name: '开启全局 Bypass' });
    const backendBypassRow = page.locator('.backend-details dl > div').filter({ hasText: '全局 Bypass' });
    await expect(toggle).not.toBeChecked();
    await expect(backendBypassRow).toContainText('已关闭');
    await bypassSection.scrollIntoViewIfNeeded();
    await capture(page, '01-settings-bypass-off.png');

    // 2. Real OFF runtime: shell (approval = "ask") requires owner confirmation and records basis = "owner".
    await openView(page, '对话');
    await send(page, turns.allow);
    await expect(approvals(page).getByText('Shell 命令请求', { exact: true })).toBeVisible();
    await expect(approvals(page).getByText(turns.command, { exact: true })).toBeVisible();
    await approvals(page).getByRole('button', { name: '允许', exact: true }).click();
    await expect(approvals(page)).toHaveCount(0);
    await expect(inline(page).getByText(`命令输出：${turns.commandOutput}`, { exact: true })).toHaveCount(1);

    const eventsAfterOff = readShellAuditEvents(join(fixture.data, 'transcripts.db'));
    expect(eventsAfterOff.length).toBeGreaterThanOrEqual(1);
    expect(eventsAfterOff.at(-1)?.data?.basis).toBe('owner');

    // 3. Toggle Global Bypass ON -> Save -> truthfully shows pending restart while backend remains OFF.
    await openView(page, '设置');
    await toggle.click();
    await expect(toggle).toBeChecked();
    await page.getByRole('button', { name: '保存更改', exact: true }).click();
    await expect(bypassSection.getByText('已保存开启 · 重启后端后生效', { exact: true })).toBeVisible();
    await expect(backendBypassRow).toContainText('已关闭');
    await bypassSection.scrollIntoViewIfNeeded();
    await capture(page, '02-settings-bypass-pending-on.png');

    const savedOnConfig = await readFile(fixture.config, 'utf8');
    expect(savedOnConfig).toContain('bypass = true');
    expect(savedOnConfig).toContain('[shell]');
    expect(savedOnConfig).toContain('approval = "ask"');
    expect(savedOnConfig).toContain('[files]');

    // 4. Restart backend -> UI immediately reflects live ON state and module settings keep original policies.
    await page.getByRole('button', { name: '重启后端', exact: true }).click();
    await expect.poll(() => readBackendPid(page!)).not.toBe(initialPid);
    const onPid = await readBackendPid(page);
    pids.add(onPid);
    await expect(bypassSection.getByText('当前后端已开启', { exact: true })).toBeVisible();
    await expect(backendBypassRow).toContainText('已开启');
    await bypassSection.scrollIntoViewIfNeeded();
    await capture(page, '03-settings-bypass-active-on.png');

    await page.locator('.config-nav').getByRole('button', { name: 'Shell' }).click();
    await expect(page.locator('.config-notice')).toContainText('当前后端已开启全局 Bypass');
    await expect(page.locator('[data-field="shell.approval"] select')).toHaveValue('ask');
    await capture(page, '04-settings-shell-bypass-notice.png');

    // 5. Real ON runtime: shell executes automatically without owner prompt and audits basis = "bypass".
    const turnsBeforeBypass = fixture.mock.conversationTurns.length;
    await openView(page, '对话');
    await send(page, '运行命令（全局 Bypass 自动批准）');
    await expect(inline(page).getByText(`命令输出：${turns.commandOutput}`, { exact: true })).toHaveCount(2);
    await expect(approvals(page)).toHaveCount(0);

    const bypassTurn = fixture.mock.conversationTurns
      .slice(turnsBeforeBypass)
      .find((t) =>
        t.system.includes('Global authorization bypass (`bypass = true`) is active')
        && t.system.includes('Local `shell` execution is auto-approved under global `bypass = true`'));
    expect(bypassTurn).toBeTruthy();
    expect(fixture.mock.conversationTurns.slice(0, turnsBeforeBypass).some((t) =>
      t.system.includes('Global authorization bypass (`bypass = true`) is active'))).toBe(false);

    const eventsAfterOn = readShellAuditEvents(join(fixture.data, 'transcripts.db'));
    expect(eventsAfterOn.length).toBeGreaterThan(eventsAfterOff.length);
    expect(eventsAfterOn.at(-1)?.data?.basis).toBe('bypass');

    // 6. Toggle Global Bypass OFF -> Save -> Restart -> restores original policy and asks owner again.
    await openView(page, '设置');
    await page.locator('.config-nav').getByRole('button', { name: '通用' }).click();
    await expect(toggle).toBeChecked();
    await toggle.click();
    await expect(toggle).not.toBeChecked();
    await page.getByRole('button', { name: '保存更改', exact: true }).click();
    await expect(bypassSection.getByText('已保存关闭 · 重启后端后生效', { exact: true })).toBeVisible();
    await expect(backendBypassRow).toContainText('已开启');

    await page.getByRole('button', { name: '重启后端', exact: true }).click();
    await expect.poll(() => readBackendPid(page!)).not.toBe(onPid);
    const restoredPid = await readBackendPid(page);
    pids.add(restoredPid);
    await expect(bypassSection.getByText('已关闭（默认）', { exact: true })).toBeVisible();
    await expect(backendBypassRow).toContainText('已关闭');
    await bypassSection.scrollIntoViewIfNeeded();
    await capture(page, '05-settings-bypass-restored-off.png');

    const savedOffConfig = await readFile(fixture.config, 'utf8');
    expect(savedOffConfig).toContain('bypass = false');
    expect(savedOffConfig).toContain('[shell]');
    expect(savedOffConfig).toContain('approval = "ask"');
    expect(savedOffConfig).toContain('[files]');

    await openView(page, '对话');
    await send(page, '运行命令（关闭后恢复询问）');
    await expect(approvals(page).getByText('Shell 命令请求', { exact: true })).toBeVisible();
    await approvals(page).getByRole('button', { name: '拒绝', exact: true }).click();
    await expect(approvals(page)).toHaveCount(0);

    expect(errors).toEqual([]);
    expect(fixture.mock.requests).not.toContain('invalid');
  } finally {
    try {
      if (app) {
        try {
          const reported = await page?.evaluate(async () => (await window.cortana.snapshot()).backend.pid).catch(() => null);
          if (reported) pids.add(reported);
          const ownedPids = process.platform === 'win32'
            ? await app.evaluate(({ app }) => app.getAppMetrics().map(({ pid }) => pid))
            : processTree(app.process().pid!);
          for (const owned of ownedPids) pids.add(owned);
        } finally {
          await app.close();
        }
        await expect.poll(() => [...pids].filter(running), { message: 'test processes still alive after Electron quit' }).toEqual([]);
      }
    } finally {
      await fixture.close();
    }
  }
});
