import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { access, appendFile, mkdir, readFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron, expect, test, type ElectronApplication, type Page } from '@playwright/test';
import { createRealFixture, running } from './real-fixture.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const bundle = process.env.CORTANA_PACKAGE_APP
  ? resolve(process.env.CORTANA_PACKAGE_APP)
  : process.platform === 'win32'
    ? join(desktop, 'release/win-unpacked')
    : join(desktop, 'release', process.arch === 'x64' ? 'mac' : `mac-${process.arch}`, 'Cortana.app');
const packagedBackend = join(bundle, process.platform === 'win32' ? 'resources/bin/cortana.exe' : 'Contents/Resources/bin/cortana');
const realLayerfsBin = process.env.CORTANA_REAL_LAYERFS_BIN ? resolve(process.env.CORTANA_REAL_LAYERFS_BIN) : '';
const screenshotDir = process.env.CORTANA_LAYERFS_SCREENSHOT_DIR ? resolve(process.env.CORTANA_LAYERFS_SCREENSHOT_DIR) : '';

const menuTrigger = (page: Page) => page.getByRole('button', { name: '功能菜单', exact: true });
const nav = (page: Page, name: string) => page.getByRole('navigation', { name: '功能导航' }).getByRole('button', { name, exact: true });
const settingsNav = (page: Page, name: string) => page.getByRole('navigation', { name: '设置分类' }).getByRole('button', { name, exact: true });
const composer = (page: Page) => page.getByRole('textbox', { name: '消息', exact: true });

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

async function openSettingsCategory(page: Page, category: string) {
  await menuTrigger(page).click();
  await nav(page, '设置').click();
  await settingsNav(page, category).click();
}

async function setTheme(page: Page, theme: 'light' | 'dark') {
  await settingsNav(page, '通用').click();
  await page.getByRole('combobox', { name: '外观', exact: true }).selectOption(theme);
  await expect(page.locator(':root')).toHaveAttribute('data-theme', theme);
}

async function capture(page: Page, name: string) {
  if (!screenshotDir) return;
  await mkdir(screenshotDir, { recursive: true });
  await page.screenshot({ path: join(screenshotDir, name), fullPage: false });
}

test('packaged Settings → Code Agent → LayerFS toggle, availability, restart persistence, and screenshots @package', async ({}, info) => {
  test.skip(!existsSync(packagedBackend), `Packaged app missing at ${bundle}. Build with desktop/scripts/package.mjs first.`);
  info.setTimeout(90_000);
  expect(process.env.CORTANA_BIN ?? '').toBe('');

  const fixture = await createRealFixture();
  await appendFile(fixture.config, `
[code_agent]
default = "claude_code"

[claude_code]
approval = "auto"

[codex]
approval = "ask"
`);

  let app: ElectronApplication | undefined;
  let page: Page | undefined;
  const pids = new Set<number>();
  const errors: string[] = [];

  try {
    app = await _electron.launch({
      executablePath: join(bundle, process.platform === 'win32' ? 'Cortana.exe' : 'Contents/MacOS/Cortana'),
      args: [],
      cwd: desktop,
      chromiumSandbox: true,
      timeout: 20_000,
      env: {
        ...fixture.env,
        CORTANA_DESKTOP_E2E: '1',
        CORTANA_DESKTOP_USER_DATA: join(fixture.root, 'electron'),
      },
    });
    app.context().on('console', (message) => { if (message.type() === 'error') errors.push(message.text()); });
    app.context().on('weberror', (error) => errors.push(error.error().message));
    page = await app.firstWindow();
    expect(await app.evaluate(({ BrowserWindow }) => {
      const window = BrowserWindow.getAllWindows()[0];
      return { visible: window.isVisible(), focused: window.isFocused() };
    })).toEqual({ visible: false, focused: false });

    await expect(composer(page)).toBeEnabled({ timeout: 20_000 });
    const initialPid = await page.evaluate(async () => (await window.cortana.snapshot()).backend.pid);
    expect(initialPid).toBeTruthy();
    if (initialPid) pids.add(initialPid);

    await openSettingsCategory(page, '通用');
    await setTheme(page, 'light');
    await expect(page.getByText('已连接', { exact: true })).toBeVisible();
    await expect(page.locator('.backend-details')).toContainText('LayerFS');
    await expect(page.locator('.backend-details')).toContainText('已关闭（默认）');

    await settingsNav(page, 'Code Agent').click();
    const layerfsCard = page.getByRole('region', { name: 'LayerFS', exact: true });
    await expect(layerfsCard).toBeVisible();
    const toggle = layerfsCard.getByRole('switch', { name: '启用 LayerFS 工作区', exact: true });
    await expect(toggle).not.toBeChecked();
    await expect(layerfsCard).toContainText('已关闭（默认）');
    await expect(layerfsCard).toContainText('缺少依赖');
    await layerfsCard.scrollIntoViewIfNeeded();
    await capture(page, '01-settings-code-agent-layerfs-default-off-light.png');

    // Toggle ON -> save -> restart -> verify active ON even with missing dependency.
    await toggle.click();
    await expect(toggle).toBeChecked();
    await expect(layerfsCard).toContainText('待保存开启');
    await page.getByRole('button', { name: '保存更改', exact: true }).click();
    await expect(layerfsCard).toContainText('已保存开启 · 重启后端后生效');
    await page.getByRole('button', { name: '重启后端', exact: true }).click();
    await expect(layerfsCard).toContainText('当前后端已开启', { timeout: 20_000 });
    const secondPid = await page.evaluate(async () => (await window.cortana.snapshot()).backend.pid);
    expect(secondPid && secondPid !== initialPid).toBeTruthy();
    if (secondPid) pids.add(secondPid);

    await settingsNav(page, '通用').click();
    await expect(page.locator('.backend-details')).toContainText('已开启 · 依赖不可用');

    // If real LayerFS binary is provided, configure its command path, save, restart, verify live version 2.0.1 & capture light + dark screenshots.
    await settingsNav(page, 'Code Agent').click();
    if (realLayerfsBin && existsSync(realLayerfsBin)) {
      const commandInput = layerfsCard.getByRole('textbox', { name: 'LayerFS 命令', exact: true });
      if (!await commandInput.isVisible()) {
        await layerfsCard.getByText('命令与目录设置（可选）', { exact: true }).click();
      }
      await expect(commandInput).toBeVisible();
      await commandInput.fill(realLayerfsBin);
      await page.getByRole('button', { name: '保存更改', exact: true }).click();
      await page.getByRole('button', { name: '重启后端', exact: true }).click();
      await expect(layerfsCard).toContainText('依赖可用 · v2.0.1', { timeout: 20_000 });
      await expect(layerfsCard).toContainText('当前后端已开启');
      const thirdPid = await page.evaluate(async () => (await window.cortana.snapshot()).backend.pid);
      if (thirdPid) pids.add(thirdPid);

      await layerfsCard.scrollIntoViewIfNeeded();
      await capture(page, '02-settings-code-agent-layerfs-enabled-v201-light.png');

      await setTheme(page, 'dark');
      await expect(page.locator('.backend-details')).toContainText('已开启 · v2.0.1');
      await settingsNav(page, 'Code Agent').click();
      await layerfsCard.scrollIntoViewIfNeeded();
      await capture(page, '03-settings-code-agent-layerfs-enabled-v201-dark.png');
    }

    // Toggle back OFF -> save -> restart -> verify restored OFF state and persisted config.
    await toggle.click();
    await expect(toggle).not.toBeChecked();
    await expect(layerfsCard).toContainText('待保存关闭');
    await page.getByRole('button', { name: '保存更改', exact: true }).click();
    await expect(layerfsCard).toContainText('已保存关闭 · 重启后端后生效');
    await page.getByRole('button', { name: '重启后端', exact: true }).click();
    await expect(layerfsCard).toContainText('已关闭（默认）', { timeout: 20_000 });
    const finalPid = await page.evaluate(async () => (await window.cortana.snapshot()).backend.pid);
    if (finalPid) pids.add(finalPid);

    const savedToml = await readFile(fixture.config, 'utf8');
    expect(savedToml).toContain('[code_agent.layerfs]');
    expect(savedToml).toContain('enabled = false');

    await expect(page.getByRole('alert')).toHaveCount(0);
    expect(errors).toEqual([]);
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
      await expect(access(fixture.root)).rejects.toMatchObject({ code: 'ENOENT' });
    }
  }
});
