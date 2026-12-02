import { useCallback, useEffect, useRef, useState } from 'react';
import { Dialog } from './components';
import { channel, describe, invoke } from './model';

type Info = { version: string; channel: string; unavailable: string | null };
type Offer = { version: string; notes: string | null; published: string; size: number };
type Progress = { downloaded: number; total: number | null };
type Phase = 'idle' | 'checking' | 'current' | 'available' | 'downloading' | 'ready' | 'installing' | 'failed';
const lastCheckKey = 'pelita.updates.checked';
const skipKey = 'pelita.updates.skipped';
const checkInterval = 12 * 60 * 60 * 1000;

function preference(key: string, value?: string) {
  try {
    if (value !== undefined) localStorage.setItem(key, value);
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function skippedVersions(): string[] {
  try {
    const saved: unknown = JSON.parse(preference(skipKey) ?? '[]');
    return Array.isArray(saved) ? saved.filter(value => typeof value === 'string') : [];
  } catch {
    return [];
  }
}

export function useUpdates() {
  const [info, setInfo] = useState<Info | null>(null);
  const [phase, setPhase] = useState<Phase>('idle');
  const [offer, setOffer] = useState<Offer | null>(null);
  const [error, setError] = useState('');
  const [progress, setProgress] = useState<Progress>({ downloaded: 0, total: null });
  const [checked, setChecked] = useState(() => {
    const value = Number(preference(lastCheckKey));
    return value > 0 && value <= 8.64e15 ? value : null;
  });
  const [skipped, setSkipped] = useState(skippedVersions);
  const [reminded, setReminded] = useState<string | null>(null);
  const running = useRef(false);

  useEffect(() => {
    if (window.__TAURI__) void invoke<Info>('update_info').then(setInfo).catch(() => undefined);
  }, []);

  const check = useCallback(async (manual: boolean) => {
    if (!info || info.unavailable || running.current) return;
    running.current = true;
    setPhase('checking');
    setError('');
    setOffer(null);
    const now = Date.now();
    preference(lastCheckKey, String(now));
    setChecked(now);
    try {
      const next = await invoke<Offer | null>('check_update');
      setOffer(next);
      setPhase(next ? 'available' : 'current');
    } catch (error) {
      setPhase(manual ? 'failed' : 'idle');
      if (manual) setError(describe(error));
    } finally {
      running.current = false;
    }
  }, [info]);

  useEffect(() => {
    if (!info || info.unavailable) return;
    const timer = setTimeout(() => {
      const elapsed = Date.now() - (Number(preference(lastCheckKey)) || 0);
      if (elapsed >= checkInterval || elapsed < 0) void check(false);
    }, 4000);
    return () => clearTimeout(timer);
  }, [check, info]);

  async function download(blocked: () => string) {
    if (!offer || running.current || phase !== 'available') return;
    const reason = blocked();
    if (reason) { setError(reason); return; }
    running.current = true;
    setError('');
    setPhase('downloading');
    setProgress({ downloaded: 0, total: null });
    try {
      await invoke('download_update', { version: offer.version, progress: channel<Progress>(setProgress) });
      setPhase('ready');
    } catch (error) {
      setError(describe(error));
      setPhase('available');
    } finally {
      running.current = false;
    }
  }

  async function install(blocked: () => string) {
    if (!offer || running.current || phase !== 'ready') return;
    const reason = blocked();
    if (reason) { setError(reason); return; }
    running.current = true;
    setError('');
    setPhase('installing');
    try {
      await invoke('install_update', { version: offer.version });
    } catch (error) {
      setError(describe(error));
      setPhase('ready');
      running.current = false;
    }
  }

  async function openRelease() {
    try { await invoke('open_update_release'); }
    catch (error) { setError(describe(error)); }
  }

  function defer(skip: boolean) {
    if (!offer) return;
    if (skip) {
      const versions = [...new Set([...skipped, offer.version])];
      preference(skipKey, JSON.stringify(versions));
      setSkipped(versions);
    } else setReminded(offer.version);
  }

  return { info, phase, offer, error, progress, checked, check, download, install, openRelease, defer,
    notify: !!offer && !skipped.includes(offer.version) && offer.version !== reminded };
}

const number = new Intl.NumberFormat();
const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });

export function UpdatesDialog({ updates, blocked, close }: {
  updates: ReturnType<typeof useUpdates>; blocked: () => string; close: () => void;
}) {
  const { info, phase, offer, error, progress, checked } = updates;
  const working = phase === 'checking' || phase === 'downloading' || phase === 'installing';
  const message = {
    idle: '', checking: 'Checking for updates…', current: 'Pelita is up to date.',
    available: 'An update is available.', downloading: 'Downloading and verifying update…',
    ready: 'The update is verified and ready to install. Pelita will close and relaunch.',
    installing: 'Installing update. Pelita will relaunch when installation finishes.', failed: '',
  }[phase];
  const reason = offer && blocked();
  const published = offer && Date.parse(offer.published);
  return <Dialog title="About Pelita" close={() => { if (phase !== 'installing') close(); }}>
    <dl className="shortcuts">
      <div><dt>Installed version</dt><dd>{info?.version ?? 'Unavailable'}</dd></div>
      {info && <div><dt>Release channel</dt><dd>{info.channel}</dd></div>}
      <div><dt>Last checked</dt><dd>{checked ? date.format(checked) : 'Never'}</dd></div>
      {offer && <>
        <div><dt>Available version</dt><dd>{offer.version}</dd></div>
        {typeof published === 'number' && Number.isFinite(published) && <div><dt>Published</dt><dd>{date.format(published)}</dd></div>}
        <div><dt>Download size</dt><dd>{number.format(offer.size)} bytes</dd></div>
      </>}
    </dl>
    {(info?.unavailable || message) && <p role="status">{info?.unavailable || message}</p>}
    {error && <p className="problem" role="alert">{error}</p>}
    {reason && reason !== error && <p>{reason}</p>}
    {offer?.notes && <details className="update-notes"><summary>Release notes</summary><p>{offer.notes}</p></details>}
    {phase === 'downloading' && <div className="update-progress">
      <progress aria-label="Update download" value={progress.total === null ? undefined : progress.downloaded} max={progress.total ?? undefined} />
      <span>{number.format(progress.downloaded)}{progress.total === null ? '' : ` / ${number.format(progress.total)}`} bytes</span>
    </div>}
    <div className="update-actions">
      {phase === 'available' && <button type="button" className="primary" disabled={!!reason} onClick={() => void updates.download(blocked)}>
        {error ? 'Retry Download' : 'Download and Install…'}
      </button>}
      {phase === 'ready' && <button type="button" className="primary" disabled={!!reason} onClick={() => void updates.install(blocked)}>Install and Restart</button>}
      {info && !info.unavailable && <button type="button" disabled={working} onClick={() => void updates.check(true)}>Check for Updates</button>}
      {offer && phase !== 'installing' && <button type="button" onClick={() => { updates.defer(false); close(); }}>Remind Me Later</button>}
      {offer && !working && <button type="button" onClick={() => { updates.defer(true); close(); }}>Skip This Version</button>}
      <button type="button" disabled={working} onClick={() => void updates.openRelease()}>{offer ? 'View Release on GitHub' : 'View Releases on GitHub'}</button>
    </div>
  </Dialog>;
}
