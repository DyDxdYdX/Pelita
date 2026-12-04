import { useEffect, useRef, useState } from 'react';
import { Dialog } from './components';
import { describe, invoke } from './model';

type Pack = {
  token: string; id: string; title: string; publisher: string; version: string;
  appCompatibility: string; appVersion: string; compatible: boolean; license: string; songs: number;
};
type Installed = Pack & { enabled: boolean };
type Review = Pack & { replacing: boolean };
type Action = 'enable' | 'disable' | 'uninstall';
type Impact = { revision: number; services: { service: string; title: string; items: string[] }[] };
type Confirmation = { pack: Installed; action: 'disable' | 'uninstall'; impact: Impact };

function PackDetails({ pack }: { pack: Pack }) {
  return <>
    <p>{pack.publisher} · Version {pack.version} · {pack.songs} {pack.songs === 1 ? 'song' : 'songs'}</p>
    <p>{pack.id}</p>
    <p>Requires Pelita {pack.appCompatibility} · {pack.compatible ? 'Compatible with' : 'Incompatible with'} {pack.appVersion}</p>
    <h3>Publisher’s license</h3>
    <p className="pack-license" tabIndex={0}>{pack.license}</p>
  </>;
}

export function SongbookPacks({ target, close }: { target?: string; close: (changed: boolean) => void }) {
  const [packs, setPacks] = useState<Installed[] | null>(null);
  const [review, setReview] = useState<Review | null>(null);
  const [confirm, setConfirm] = useState<Confirmation | null>(null);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const running = useRef(false);
  const changed = useRef(false);

  useEffect(() => {
    let active = true;
    void invoke<Installed[]>('installed_packs').then(next => {
      if (active) setPacks(next);
    }).catch(failure => { if (active) setError(describe(failure)); });
    return () => { active = false; };
  }, []);

  async function run(label: string, task: () => Promise<void>) {
    if (running.current) return;
    running.current = true;
    setBusy(label);
    setError('');
    setNotice('');
    try {
      await task();
    } catch (failure) {
      setError(describe(failure));
    } finally {
      running.current = false;
      setBusy('');
    }
  }

  async function refresh(message: string) {
    changed.current = true;
    setPacks(await invoke<Installed[]>('installed_packs'));
    setNotice(message);
  }

  function finish(install: boolean) {
    if (!review) return;
    void run(install ? 'Activating pack…' : 'Closing review…', async () => {
      setReview(null);
      await invoke('finish_pack', { token: review.token, install });
      if (install) await refresh(`${review.title} installed.`);
    });
  }

  function change(pack: Installed, action: Action, revision?: number) {
    void run('Updating songbook packs…', async () => {
      setConfirm(null);
      await invoke('change_pack', { id: pack.id, token: pack.token, action, revision });
      await refresh(`${pack.title} ${action === 'uninstall' ? 'uninstalled' : action === 'enable' ? 'enabled' : 'disabled'}.`);
    });
  }

  function inspect(pack: Installed, action: Confirmation['action']) {
    void run('Checking affected services…', async () => {
      const impact = await invoke<Impact>('pack_impact', { id: pack.id });
      setConfirm({ pack, action, impact });
    });
  }

  function dismiss() {
    if (running.current) return;
    if (review) finish(false);
    else if (confirm) setConfirm(null);
    else close(changed.current);
  }

  const action = confirm?.action === 'disable' ? 'Disable pack' : 'Uninstall pack';
  return <Dialog title={review ? 'Review songbook pack' : confirm ? action : 'Songbook packs'}
    close={dismiss}
    onSubmit={review ? () => finish(true) : confirm ? () => change(confirm.pack, confirm.action, confirm.impact.revision) : undefined}
    submitLabel={review ? review.replacing ? 'Replace installed pack' : 'Install pack' : action}
    disabled={!!busy || (review ? !review.compatible : false)}>
    {review ? <>
      <h3>{review.title}</h3>
      <PackDetails pack={review} />
      {review.replacing && <p>Saved service items keep their snapshots. Any variant absent from this version will be flagged in preflight.</p>}
    </> : confirm ? <>
      <h3>{confirm.pack.title}</h3>
      {confirm.impact.services.length ? <>
        <p>Preflight will flag these saved items until the pack is restored or you choose a replacement.</p>
        <ul>{confirm.impact.services.map(service => <li key={service.service}>
          <strong>{service.title}</strong>
          <ul>{service.items.map((item, index) => <li key={index}>{item}</li>)}</ul>
        </li>)}</ul>
      </> : <p>No saved services reference this pack.</p>}
    </> : <>
      {target && packs && !packs.some(pack => pack.id === target) &&
        <p>Install the original archive for {target} or a compatible version with the same variant keys.</p>}
      <button type="button" disabled={!!busy} onClick={() => void run('Validating local pack…', async () => {
        setReview(await invoke<Review | null>('review_pack'));
      })}>Choose pack file</button>
      {packs?.length === 0 && <p>No songbook packs installed.</p>}
      {packs?.map(pack => <details key={pack.id} open={pack.id === target || undefined} className="panel presentation-details">
        <summary>{pack.title} · {pack.enabled ? 'Enabled' : 'Disabled'}</summary>
        <PackDetails pack={pack} />
        <div className="utility-actions">
          <button type="button" disabled={!!busy} onClick={() => pack.enabled ? inspect(pack, 'disable') : change(pack, 'enable')}>
            {pack.enabled ? 'Disable' : 'Enable'}
          </button>
          <button type="button" disabled={!!busy} onClick={() => inspect(pack, 'uninstall')}>Uninstall</button>
        </div>
      </details>)}
    </>}
    {(busy || notice) && <p role="status">{busy || notice}</p>}
    {error && <p className="problem" role="alert">{error}</p>}
  </Dialog>;
}
