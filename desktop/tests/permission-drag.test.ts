import type { WebContents } from 'electron';
import { afterEach, expect, it, vi } from 'vitest';
import { dragPermissionApp, permissionIcon } from '../src/main/permission-drag';

const fixture = vi.hoisted(() => ({
  path: '/Applications/Cortana.app',
  icon: { isEmpty: vi.fn(() => false), toDataURL: vi.fn(() => 'data:image/png;base64,icon') },
  read: vi.fn(() => Buffer.from('icon')),
  decode: vi.fn(),
}));
vi.mock('../src/main/permissions', () => ({ appPath: fixture.path }));
vi.mock('node:fs', () => ({ readFileSync: fixture.read }));
vi.mock('electron', () => ({
  app: { isPackaged: true },
  nativeImage: { createFromBuffer: fixture.decode },
}));

afterEach(() => vi.clearAllMocks());

it('prepares a Retina icon and drags only the running application bundle', async () => {
  const startDrag = vi.fn();
  const contents = { startDrag } as unknown as WebContents;
  expect(() => dragPermissionApp(contents)).toThrow();
  fixture.decode.mockReturnValue(fixture.icon);
  expect(await permissionIcon()).toBe('data:image/png;base64,icon');
  expect(fixture.decode).toHaveBeenCalledWith(Buffer.from('icon'), { scaleFactor: 2 });
  dragPermissionApp(contents);
  expect(startDrag).toHaveBeenCalledWith({ file: '/Applications/Cortana.app', icon: fixture.icon });
  fixture.icon.isEmpty.mockReturnValueOnce(true);
  expect(() => dragPermissionApp(contents)).toThrow();
  expect(startDrag).toHaveBeenCalledTimes(1);
  expect(fixture.read).toHaveBeenCalledOnce();
});
