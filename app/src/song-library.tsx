import { useEffect, useRef, useState, type ChangeEvent } from 'react';
import { contentDetail, Dialog, IconButton, SlideView } from './components';
import { importFiles } from './import';
import {
  acceptKind, assetUrl, describe, invoke, newId, replaceAsset, textSlides,
  type Asset, type Content, type Item, type Kind, type Missing, type SongLink,
} from './model';
import { preparePresentation } from './presentations';
import type { Selection } from './presentation-batch';

type Collection = { id: string; name: string; pack: boolean };
type Song = { id: string; collection: string; title: string; number: string };
type Variant = { id: string; name: string; content: Content };
type Detail = { song: Song; preferred: string | null; variants: Variant[]; pack: string | null };
type VariantKind = 'lyrics' | 'deck' | 'video';
type VariantDraft = { id: string; name: string; format: VariantKind; content?: Content; text: string };
type Form = { kind: 'collection'; name: string } | { kind: 'song'; song: Song }
  | { kind: 'variant'; draft: VariantDraft };
type FileChoice = { accept: string; only?: Kind; multiple?: boolean; apply: (assets: Asset[]) => Content };

const variantNames: Record<VariantKind, string> = { lyrics: 'Text lyrics', deck: 'Slide deck', video: 'MP4 video' };

function VariantPreview({ variant, audioFree }: { variant: Variant; audioFree: boolean }) {
  const [index, setIndex] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [error, setError] = useState('');
  const video = useRef<HTMLVideoElement>(null);
  const content = variant.content;
  const slides = content.kind === 'slides' ? content.slides : [];
  return <section className="song-preview" aria-label="Private variant preview">
    <h3>Private preview</h3>
    <div className="preview-screen">
      {slides[index] && <SlideView slide={slides[index]} />}
      {content.kind === 'video' && <video ref={video} className="frame-image" src={assetUrl(content.video)}
        muted playsInline preload="metadata" aria-label="Private video preview"
        onPlay={() => setPlaying(true)} onPause={() => setPlaying(false)} onEnded={() => setPlaying(false)}
        onError={() => setError('This video could not be decoded. Choose another variant or replace the file.')} />}
    </div>
    {!!slides.length && <div className="inline-controls">
      <IconButton icon="left" label="Previous private slide" disabled={index === 0} onClick={() => setIndex(index - 1)} />
      <span className="slide-count">{index + 1} / {slides.length}</span>
      <IconButton icon="right" label="Next private slide" disabled={index >= slides.length - 1} onClick={() => setIndex(index + 1)} />
    </div>}
    {content.kind === 'video' && <button type="button" onClick={() => {
      if (video.current?.paused) void video.current.play().catch(() => setError('The video preview could not play.'));
      else video.current?.pause();
    }}>{playing ? 'Pause video preview' : 'Play muted video preview'}</button>}
    {content.kind === 'slides' && content.audio && (audioFree
      ? <label>Test {content.audio.name}<audio controls preload="none" src={assetUrl(content.audio)}
        onError={() => setError('The accompaniment could not play. Replace the MP3 or choose another variant.')} /></label>
      : <small>Close projector output and stop service audio to test the MP3.</small>)}
    {error && <p className="problem" role="alert">{error}</p>}
  </section>;
}

export function SongLibrary({ target, replacing, audioFree, close, managePacks, useVariant }: {
  target?: SongLink;
  replacing: boolean;
  audioFree: boolean;
  close: () => void;
  managePacks: () => void;
  useVariant: (song: Song, variant: Variant, pack: string | null) => Promise<void>;
}) {
  const [collections, setCollections] = useState<Collection[]>([]);
  const [collection, setCollection] = useState('');
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<Song[] | null>(null);
  const [detail, setDetail] = useState<Detail | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [checked, setChecked] = useState<{ variant: Variant; missing: Missing[] } | null>(null);
  const [form, setForm] = useState<Form | null>(null);
  const [busy, setBusy] = useState('');
  const [canCancel, setCanCancel] = useState(false);
  const [error, setError] = useState('');
  const [searchError, setSearchError] = useState('');
  const operation = useRef<AbortController | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const fileChoice = useRef<FileChoice | null>(null);
  const variant = detail?.variants.find(entry => entry.id === selected);
  const link = detail && variant ? { song: detail.song.id, variant: variant.id, pack: detail.pack ?? undefined } : null;
  const issues = checked && checked.variant === variant ? checked.missing : null;
  const draft = form?.kind === 'variant' ? form.draft : null;
  const finding = !detail && !form && !target;

  useEffect(() => {
    let active = true;
    void invoke<Collection[]>('song_collections').then(next => { if (active) setCollections(next); })
      .catch(failure => { if (active) setError(describe(failure)); });
    if (target) {
      void invoke<Detail>('song_detail', { id: target.song }).then(next => {
        if (active) showSong(next, target.variant);
      }).catch(failure => { if (active) setError(describe(failure)); });
    }
    return () => { active = false; };
  }, [target]);

  useEffect(() => {
    if (!finding) return;
    let active = true;
    setSearchError('');
    const timer = window.setTimeout(() => {
      void invoke<Song[]>('search_songs', { collection: collection || null, query }).then(next => {
        if (active) setResults(next);
      }).catch(failure => {
        if (active) setSearchError(describe(failure));
      });
    }, 60);
    return () => { active = false; window.clearTimeout(timer); };
  }, [collection, query, finding]);

  useEffect(() => {
    if (finding) searchInput.current?.focus();
  }, [finding]);

  useEffect(() => {
    if (!variant || !detail || form) return;
    let active = true;
    void invoke<Missing[]>('check_song_variant', { link: { song: detail.song.id, variant: variant.id } })
      .then(missing => { if (active) setChecked({ variant, missing }); })
      .catch(failure => { if (active) setError(describe(failure)); });
    return () => { active = false; };
  }, [detail, variant, form]);

  function showSong(next: Detail, pick: string | null = next.preferred) {
    setDetail(next);
    setSelected(next.variants.some(entry => entry.id === pick) ? pick : next.preferred);
    setChecked(null);
    setForm(null);
  }

  async function run(label: string, task: (signal: AbortSignal) => Promise<void>, cancellable = false) {
    if (operation.current) return;
    const abort = new AbortController();
    operation.current = abort;
    setBusy(label);
    setCanCancel(cancellable);
    setError('');
    try {
      await task(abort.signal);
    } catch (failure) {
      setError(abort.signal.aborted ? 'Import cancelled.' : describe(failure));
    } finally {
      operation.current = null;
      setBusy('');
      setCanCancel(false);
    }
  }

  function newSong() {
    const book = collections.find(book => book.id === collection && !book.pack)?.id ?? collections.find(book => !book.pack)?.id;
    if (book) setForm({ kind: 'song', song: { id: newId(), collection: book, title: '', number: '' } });
  }

  function editVariant(entry?: Variant) {
    const content = entry?.content;
    const slides = content?.kind === 'slides' ? content.slides : [];
    const lyrics = slides.length > 0 && slides.every(slide => slide.kind === 'text');
    const format = content?.kind === 'video' ? 'video' : slides.length && !lyrics ? 'deck' : 'lyrics';
    setForm({ kind: 'variant', draft: {
      id: entry?.id ?? newId(), name: entry?.name ?? '', format, content,
      text: lyrics ? slides.map(slide => slide.kind === 'text' ? slide.text : '').join('\n---\n') : '',
    } });
  }

  function updateDraft(next: VariantDraft) {
    setForm({ kind: 'variant', draft: next });
  }

  async function saveVariant(draft: Pick<Variant, 'id' | 'name'>, content: Content) {
    if (!detail) return;
    const next = await invoke<Detail>('save_song_variant', {
      song: detail.song.id, variant: { id: draft.id, name: draft.name, content },
    });
    showSong(next, draft.id);
  }

  function submit() {
    if (form?.kind === 'collection') void run('Saving collection…', async () => {
      const created = await invoke<Collection>('create_song_collection', { name: form.name });
      setCollections(prev => [...prev, created].sort((a, b) => a.name.localeCompare(b.name)));
      setCollection(created.id);
      setResults(null);
      setForm(null);
    });
    else if (form?.kind === 'song') void run('Saving song…', async () => {
      showSong(await invoke<Detail>('save_song', { song: form.song }), detail ? selected : null);
    });
    else if (draft) void run('Saving variant…', async () => {
      const content = draft.format === 'lyrics'
        ? { kind: 'slides' as const, slides: textSlides(draft.text), audio: draft.content?.kind === 'slides' ? draft.content.audio : null }
        : draft.content;
      if (content) await saveVariant(draft, content);
    });
    else if (detail && variant && issues?.length === 0) void run('Saving service…', async () => {
      await useVariant(detail.song, variant, detail.pack);
      close();
    });
  }

  function pickFiles(choice: FileChoice) {
    const node = input.current!;
    fileChoice.current = choice;
    node.accept = choice.accept;
    node.multiple = !!choice.multiple;
    node.value = '';
    node.click();
  }

  function filesChosen(event: ChangeEvent<HTMLInputElement>) {
    const files = Array.from(event.currentTarget.files ?? []);
    const choice = fileChoice.current;
    if (!files.length || !choice) return;
    void run('Preparing files…', async signal => {
      const assets = await importFiles(files, setBusy, signal, choice.only);
      const content = choice.apply(assets);
      if (draft) updateDraft({ ...draft, content });
      else if (variant) await saveVariant(variant, content);
    }, true);
  }

  function powerpoint() {
    void run('Preparing PowerPoint…', async signal => {
      const source = draft ? (await invoke<Selection[]>('pick_import_files', { presentationsOnly: true }))[0] : undefined;
      if (draft && !source) return;
      const prepared = await preparePresentation(
        source ? { kind: 'source', id: source.id } : { kind: 'regenerate_variant', link: link! },
        progress => setBusy(progress.message), signal,
      );
      const before = draft?.content ?? variant?.content;
      const content: Content = {
        kind: 'slides', slides: prepared.slides, presentation: prepared.presentation,
        audio: before?.kind === 'slides' ? before.audio : null,
      };
      if (draft) updateDraft({ ...draft, name: draft.name || prepared.title, content });
      else if (variant) await saveVariant(variant, content);
    }, true);
  }

  const submitLabel = form?.kind === 'collection' ? 'Create collection' : form?.kind === 'song' ? 'Save song'
    : draft ? 'Save variant' : replacing ? 'Use in this service item' : 'Add to service';
  const disabled = !!busy || (form?.kind === 'collection' ? !form.name.trim()
    : form?.kind === 'song' ? !form.song.title.trim()
    : draft ? !draft.name.trim() || (draft.format === 'lyrics' ? !draft.text.trim() : !draft.content)
    : !variant || issues?.length !== 0);
  const currentDeck = draft?.content?.kind === 'slides' ? draft.content : undefined;

  return <Dialog title={replacing ? 'Choose service variant' : 'Song library'}
    close={() => { if (!operation.current) close(); }} onSubmit={form || variant ? submit : undefined} submitLabel={submitLabel} disabled={disabled}>
    <input ref={input} type="file" hidden onChange={filesChosen} />
    {finding && <>
      <label>Collection<select value={collection} onChange={event => {
        setCollection(event.target.value); setResults(null);
      }}>
        <option value="">All collections</option>
        {collections.map(book => <option key={book.id} value={book.id}>{book.name}</option>)}
      </select></label>
      <label>Search songs<input ref={searchInput} type="search" autoComplete="off" maxLength={160}
        placeholder="Title, number, or lyrics" value={query} onChange={event => { setQuery(event.target.value); setResults(null); }} /></label>
      <div className="utility-actions">
        <button type="button" disabled={!collections.some(book => !book.pack) || !!busy} onClick={newSong}>New song</button>
        <button type="button" disabled={!!busy} onClick={() => setForm({ kind: 'collection', name: '' })}>New collection</button>
        <button type="button" disabled={!!busy} onClick={managePacks}>Songbook packs</button>
      </div>
      <section aria-label="Song results" aria-busy={results === null && !searchError}>
        <p role="status">{searchError || (!results ? 'Searching…' : results.length > 100
          ? 'Showing the first 100 matches. Refine your search.' : results.length ? `${results.length} ${results.length === 1 ? 'song' : 'songs'}` : 'No songs found.')}</p>
        {!!results?.length && <ul className="song-results">
          {results.slice(0, 100).map(song => <li key={song.id}>
            <button type="button" disabled={!!busy} onClick={() => void run('Opening song…', async () => {
              showSong(await invoke<Detail>('song_detail', { id: song.id }));
            })}>
              <strong>{song.title}</strong>
              <small>{[collections.find(book => book.id === song.collection)?.name, song.number].filter(Boolean).join(' · ')}</small>
            </button>
          </li>)}
        </ul>}
      </section>
    </>}
    {detail && !form && <>
      {!target && <div><button type="button" disabled={!!busy} onClick={() => {
        setDetail(null); setChecked(null); setResults(null); setError('');
      }}>Back to search</button></div>}
      <div className="song-heading">
        <h3>{detail.song.title}</h3>
        <small>{[collections.find(book => book.id === detail.song.collection)?.name, detail.song.number].filter(Boolean).join(' · ')}</small>
      </div>
      {!!detail.variants.length && <label>Variant<select value={selected ?? ''} disabled={!!busy}
        onChange={event => { setSelected(event.target.value); setChecked(null); setError(''); }}>
        {detail.variants.map(entry => <option key={entry.id} value={entry.id}>
          {entry.name} · {contentDetail(entry.content)}{detail.preferred === entry.id ? ' · Preferred' : ''}
        </option>)}
      </select></label>}
      {!detail.variants.length && <p>This song has no playable variants yet.</p>}
      <div className="utility-actions">
        {!detail.pack && <>
          <button type="button" disabled={!!busy} onClick={() => setForm({ kind: 'song', song: detail.song })}>Edit song details</button>
          <button type="button" disabled={!!busy} onClick={() => editVariant()}>New variant</button>
          {variant && <button type="button" disabled={!!busy} onClick={() => editVariant(variant)}>Edit variant</button>}
        </>}
        {variant && selected !== detail.preferred && <button type="button" disabled={!!busy}
          onClick={() => void run('Saving preference…', async () => {
            showSong(await invoke<Detail>('prefer_song_variant', { link }));
          })}>Make preferred</button>}
      </div>
      {variant && issues === null && !error && <p role="status">Checking variant files…</p>}
      {variant && issues?.length === 0 && <VariantPreview key={variant.id} variant={variant} audioFree={audioFree} />}
      {variant && !!issues?.length && <section className="song-issues" aria-label="Missing variant files">
        <p>{detail.pack ? 'Reinstall the pack or choose another variant.' : 'Relink the missing files or choose another variant.'}</p>
        {issues.map(({ asset }) => {
          const prepared = variant.content.kind === 'slides' && variant.content.presentation && asset.kind === 'png';
          return <div key={asset.id}>
            <span>{asset.name}</span>
            {!detail.pack && <button type="button" disabled={!!busy} onClick={() => {
              if (prepared) powerpoint();
              else pickFiles({ accept: acceptKind(asset.kind), only: asset.kind,
                apply: ([replacement]) => replaceAsset(variant.content, asset.id, replacement) });
            }}>{prepared ? 'Regenerate' : 'Relink'}</button>}
          </div>;
        })}
      </section>}
    </>}
    {form && <div><button type="button" disabled={!!busy} onClick={() => { setForm(null); setError(''); }}>Back</button></div>}
    {form?.kind === 'collection' && <label>Collection name<input required maxLength={100} disabled={!!busy} value={form.name}
      onChange={event => setForm({ ...form, name: event.target.value })} /></label>}
    {form?.kind === 'song' && <>
      <label>Song title<input required maxLength={160} disabled={!!busy} value={form.song.title}
        onChange={event => setForm({ ...form, song: { ...form.song, title: event.target.value } })} /></label>
      <label>Printed song number<input maxLength={80} disabled={!!busy} value={form.song.number}
        onChange={event => setForm({ ...form, song: { ...form.song, number: event.target.value } })} /></label>
      <label>Collection<select disabled={!!busy} value={form.song.collection} onChange={event => setForm({ ...form, song: { ...form.song, collection: event.target.value } })}>
        {collections.filter(book => !book.pack).map(book => <option key={book.id} value={book.id}>{book.name}</option>)}
      </select></label>
    </>}
    {draft && <>
      <label>Variant name<input required maxLength={160} value={draft.name} disabled={!!busy}
        onChange={event => updateDraft({ ...draft, name: event.target.value })} /></label>
      <label>Variant type<select disabled={!!busy} value={draft.format} onChange={event => {
        updateDraft({ ...draft, format: event.target.value as VariantKind, content: undefined });
      }}>
        {Object.entries(variantNames).map(([format, name]) => <option key={format} value={format}>{name}</option>)}
      </select></label>
      {draft.format === 'lyrics' && <label>Slide text<textarea required rows={7} disabled={!!busy} value={draft.text}
        onChange={event => updateDraft({ ...draft, text: event.target.value })} />
        <small>Put three hyphens (---) on a line by themselves to start a new slide.</small></label>}
      {draft.format === 'deck' && <div className="utility-actions">
        <button type="button" disabled={!!busy} onClick={powerpoint}>Choose PowerPoint</button>
        <button type="button" disabled={!!busy} onClick={() => pickFiles({
          accept: '.pdf,.png,.jpg,.jpeg', multiple: true,
          apply: assets => {
            if (assets.some(asset => asset.kind !== 'png' && asset.kind !== 'jpeg')) throw new Error('Choose images or PDF pages for a slide deck.');
            return { kind: 'slides', slides: assets.map(asset => ({ kind: 'image', asset })), audio: currentDeck?.audio ?? null };
          },
        })}>Choose images or PDF</button>
        {currentDeck && <button type="button" disabled={!!busy} onClick={() => pickFiles({
          accept: '.mp3', only: 'mp3', apply: ([audio]) => ({ ...currentDeck, audio }),
        })}>{currentDeck.audio ? 'Replace MP3' : 'Attach MP3'}</button>}
        {currentDeck?.audio && <button type="button" disabled={!!busy}
          onClick={() => updateDraft({ ...draft, content: { ...currentDeck, audio: null } })}>Remove MP3</button>}
      </div>}
      {draft.format === 'video' && <div><button type="button" disabled={!!busy} onClick={() => pickFiles({
        accept: '.mp4', only: 'mp4', apply: ([video]) => ({ kind: 'video', video }),
      })}>Choose MP4</button></div>}
      {draft.content && <small>{contentDetail(draft.content)}
        {currentDeck?.audio && ` · ${currentDeck.audio.name}`}
        {draft.content.kind === 'video' && ` · ${draft.content.video.name}`}</small>}
    </>}
    {target && !detail && !error && <p role="status">Opening song…</p>}
    {busy && <div className="utility-actions"><span role="status">{busy}</span>
      {canCancel && <button type="button" onClick={() => operation.current?.abort()}>Cancel import</button>}</div>}
    {error && <p className="problem" role="alert">{error}</p>}
  </Dialog>;
}

export function songItem(song: Song, variant: Variant, pack: string | null, item?: Item): Item {
  return {
    id: item?.id ?? newId(), title: item?.title ?? song.title, content: variant.content,
    song: { song: song.id, variant: variant.id, pack: pack ?? undefined },
  };
}
