import { existsSync } from 'node:fs';
import { appendFile, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron, expect, test, type ElectronApplication } from '@playwright/test';
import { createRealFixture, releaseBinary, releaseMissing } from './real-fixture.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const server = fileURLToPath(new URL('./mock-mcp-server.mjs', import.meta.url));
const secrets = /super-secret-env-999|super-secret-arg-888/;
const lookup = {
  name: 'lookup', description: '检索本地笔记', annotations: { readOnlyHint: true },
  inputSchema: { type: 'object', required: ['query'], properties: { query: { type: 'string', description: '搜索词' } } },
};
const tool = (name: string) => ({ name, inputSchema: { type: 'object' } });

test('browses, redacts and refreshes a real backend catalog from two offline stdio servers', async () => {
  test.skip(!existsSync(releaseBinary), releaseMissing);
  const fixture = await createRealFixture({ stdioOnly: true });
  let app: ElectronApplication | undefined;
  try {
    const alpha = join(fixture.root, 'alpha.json');
    const beta = join(fixture.root, 'beta.json');
    const catalog = join(fixture.data, 'mcp-catalog.json');
    expect(existsSync(catalog)).toBe(false);
    await writeFile(alpha, JSON.stringify([lookup, tool('old_tool')]));
    await writeFile(beta, JSON.stringify([tool('beta_read')]));
    await appendFile(fixture.config, `
[mcp.servers.alpha]
type = "stdio"
command = ${JSON.stringify(process.execPath)}
args = ${JSON.stringify([server, alpha])}
always_load = ["lookup"]

[mcp.servers.beta]
type = "stdio"
command = ${JSON.stringify(process.execPath)}
args = ${JSON.stringify([server, beta, '--api-key=super-secret-arg-888'])}
env = { TOP_SECRET_ENV = "super-secret-env-999" }
always_load = ["beta_read"]
`);
    app = await _electron.launch({
      cwd: desktop, args: ['--disable-background-networking', '--disable-component-update', desktop],
      chromiumSandbox: true, timeout: 15_000,
      env: {
        ...fixture.env, CORTANA_DESKTOP_E2E: '1', CORTANA_BIN: releaseBinary,
        CORTANA_DESKTOP_USER_DATA: join(fixture.root, 'electron'),
      },
    });
    const page = await app.firstWindow();
    expect(await app.evaluate(({ BrowserWindow }) => {
      const window = BrowserWindow.getAllWindows()[0];
      window.setContentSize(1120, 760);
      return { visible: window.isVisible(), focused: window.isFocused() };
    })).toEqual({ visible: false, focused: false });
    await expect(page.getByRole('textbox', { name: '消息', exact: true })).toBeEnabled();
    expect((await page.evaluate(() => window.cortana.snapshot())).backend.status?.data_dir).toBe(fixture.data);
    const onDisk = JSON.parse(await readFile(catalog, 'utf8'));
    expect(onDisk).toMatchObject({ version: 1, servers: {
      alpha: { tools: [{ name: 'lookup' }, { name: 'old_tool' }] },
      beta: { tools: [{ name: 'beta_read' }] },
    } });
    expect(await page.evaluate(() => window.cortana.mcpCatalog())).toMatchObject({
      status: 'ready', servers: {
        alpha: { fetched_at: onDisk.servers.alpha.fetched_at, tools_total_in_cache: 2, truncated: false },
        beta: { fetched_at: onDisk.servers.beta.fetched_at, tools_total_in_cache: 1, truncated: false },
      },
    });

    await page.keyboard.press('ControlOrMeta+6');
    const select = (name: string) => page.locator('.mcp-rail-item[title="' + name + '"]').click();
    const inspector = page.locator('.mcp-inspector');
    const tab = inspector.getByRole('tab', { name: /工具目录/ });
    const refresh = page.getByRole('button', { name: '刷新', exact: true });
    await select('alpha');
    const row = inspector.locator('[data-mcp-tool="lookup"]');
    await expect(row.locator('.badge.hint')).toHaveText('声明只读');
    await expect(row).toContainText('常驻');
    await row.click();
    await expect(inspector.getByRole('table').getByRole('row').last().locator('th, td'))
      .toHaveText(['query', 'string', '是', '搜索词']);
    await expect(inspector).toContainText('服务器声明（非授权）：只读取数据');
    await expect(inspector).toContainText('授权状态：未单独保存授权');
    await expect(inspector).not.toContainText('已保存授权');
    expect(await page.content()).not.toMatch(secrets);

    await select('beta');
    await expect(inspector.locator('[data-mcp-tool="beta_read"]')).toBeVisible();
    await inspector.getByRole('tab', { name: '配置与资源' }).click();
    const properties = inspector.locator('.mcp-properties');
    await expect(properties.locator('dd').filter({ hasText: 'TOP_SECRET_ENV' }).locator('.badge')).toHaveText('已设置 · 不回显');
    await expect(properties.locator('dt:text-is("参数") + dd .badge')).toHaveText('已设置 · 不回显');
    await expect(inspector.getByRole('button', { name: '编辑配置', exact: true })).toHaveCount(1);
    expect(await page.content()).not.toMatch(secrets);
    const config = await page.evaluate(() => window.cortana.configuration({ action: 'read' }));
    expect(config).toMatchObject({ ok: true, snapshot: { settings: { mcp: { servers: {
      beta: { args: null, env: { TOP_SECRET_ENV: null } },
    } } } } });
    expect(JSON.stringify(config)).not.toMatch(secrets);

    await select('alpha');
    await expect(inspector.locator('[data-mcp-tool="old_tool"]')).toBeVisible();
    await writeFile(alpha, JSON.stringify([lookup, tool('new_tool'), tool('another_tool')]));
    await expect.poll(() => page.evaluate(async () => {
      const reply = await window.cortana.request('mcp_status');
      return reply.ok && reply.result.enabled && reply.result.servers.find((entry) => entry.name === 'alpha')?.changed;
    })).toBe(true);
    await refresh.click();
    await expect(tab.locator('.health-dot.warning')).toBeVisible();
    await expect(inspector.locator('.mcp-catalog-banner')).toContainText('缓存待刷新');
    // Refresh reads local state. Discovery asks the backend to relist the changed stdio server.
    await inspector.getByRole('tab', { name: /提示词/ }).click();
    await inspector.getByRole('button', { name: '发现此服务器的提示词' }).click();
    await expect(inspector).toContainText('没有可用的提示词。');
    await expect.poll(async () => JSON.parse(await readFile(catalog, 'utf8')).servers.alpha.tools)
      .toMatchObject([{ name: 'another_tool' }, { name: 'lookup' }, { name: 'new_tool' }]);
    await tab.click();
    await refresh.click();
    await expect(inspector.locator('[data-mcp-tool]')).toHaveCount(3);
    await expect(inspector.locator('[data-mcp-tool="new_tool"]')).toBeVisible();
    await expect(inspector.locator('[data-mcp-tool="old_tool"]')).toHaveCount(0);
    await expect(tab.locator('span')).toHaveText('3');
    await expect(tab.locator('.health-dot.warning')).toHaveCount(0);
    await expect(inspector.locator('.mcp-catalog-banner')).toHaveCount(0);
    expect(fixture.mock.requests).toEqual([]);
    expect(await page.content()).not.toMatch(secrets);
  } finally {
    try { await app?.close(); } finally { await fixture.close(); }
  }
});
