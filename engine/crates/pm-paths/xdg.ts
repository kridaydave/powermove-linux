// TypeScript counterpart of pm-paths for corpus capture/generation tools.
// macOS keeps its existing Library spelling; Linux follows the XDG base dirs.
import { homedir } from 'node:os';
import { isAbsolute, join } from 'node:path';

function base(variable: 'XDG_CONFIG_HOME' | 'XDG_CACHE_HOME' | 'XDG_DATA_HOME', fallback: string, mac: string): string {
  if (process.platform === 'darwin') return join(homedir(), mac);
  const value = process.env[variable];
  return value && isAbsolute(value) ? value : join(homedir(), fallback);
}

export function configHome(): string {
  return base('XDG_CONFIG_HOME', '.config', 'Library/Application Support');
}
export function cacheHome(): string {
  return base('XDG_CACHE_HOME', '.cache', 'Library/Caches');
}
export function dataHome(): string {
  return base('XDG_DATA_HOME', '.local/share', 'Library/Application Support');
}
// Powermove's engine cache predates the Linux port on macOS and keeps its
// `powermove-engine` spelling there; Linux uses the port's XDG cache root.
export function engineCache(...parts: string[]): string {
  if (process.platform === 'darwin') return join(cacheHome(), 'powermove-engine', ...parts);
  return join(cacheHome(), 'powermove', ...parts);
}
// The engine corpus is an Application Support/data folder on macOS, not a
// child of a `powermove` folder; Linux uses the XDG data root.
export function engineCorpus(...parts: string[]): string {
  if (process.platform === 'darwin') return join(dataHome(), 'Powermove Engine Corpus', ...parts);
  return join(dataHome(), 'powermove', 'Powermove Engine Corpus', ...parts);
}
