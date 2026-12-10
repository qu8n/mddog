import { type ReactNode, useEffect, useRef, useState } from 'react';
import {
  Alert,
  CodeBlock,
  CodeCopiedIcon,
  CopyIcon,
  ExpandIcon,
  type Hint,
  KeyPress,
  MddogFrame,
  OcticonCheck,
  OcticonCopy,
  Page,
  StatusBar,
  Tip,
  useInView,
  useLoop,
  usePointer,
} from '@/components/mddog-frame';
import { ImageZoom } from 'fumadocs-ui/components/image-zoom';
import { cn } from '@/lib/cn';
import { FlowSvg } from '@/components/flow-svg';

function Check({ done }: { done?: boolean }) {
  return (
    <span className="mdd-check" data-checked={done || undefined}>
      {done && (
        <svg viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
          <path d="M2 5.2 4.2 7.4 8 3" />
        </svg>
      )}
    </span>
  );
}

const tourAlt =
  'demo.md three ways: raw with cat, rendered by glow, and rendered by mddog with real fonts, a diagram, a photo of a dog, and math';

export function TourWindow() {
  return (
    <div className="lp-tour">
      <span className="lp-shot-light">
        <ImageZoom className="lp-shot-img" src="/tour/demo-light.webp" alt={tourAlt} width={1362} height={1040} />
      </span>
      <span className="lp-shot-dark">
        <ImageZoom className="lp-shot-img" src="/tour/demo-dark.webp" alt={tourAlt} width={1362} height={1040} />
      </span>
    </div>
  );
}

export type PickerFile = [path: string, title: string, age: string, preview: string];

export const pickerFiles: PickerFile[] = [
  ['standup.md', 'Daily standup', '2m', 'Yesterday: chased the build until it went green. Today: review two PRs, then nap. Blocked by the mail carrier, again.'],
  ['incident.md', 'Incident 42: squirrel', '40m', 'A squirrel crossed the yard at 09:14 and every dog on call barked at once. The build went red. No data was lost.'],
  ['roadmap.md', 'Roadmap', '3h', 'Q1: a faster fetch. Q2: fewer baths. Q3: teach the cat to file bug reports, if it ever shows up.'],
  ['treat-budget.md', 'Treat budget', '5h', 'Three treats per merged PR, one per green build, none for force pushes. Finance signed off, reluctantly.'],
  ['README.md', 'Good Boy Inc', '9h', 'Docs, plans, and incident notes for the team. New hires should start with onboarding.md.'],
  ['bark-log.md', 'Bark log, week 47', '20h', 'Every bark this week, with the time and the reason. Most were at the door, and two were at nothing...'],
  ['walk-log.md', 'Walk record', '1d', 'Two walks a day, 3 km each. Tuesday was cut short when the rain started.'],
  ['onboarding.md', 'Onboarding', '2d', 'Your first week, day by day. Meet the team, sniff the codebase, and pick a bed near the window.'],
  ['on-call.md', 'On-call rota', '3d', 'Who watches the door each night. Swap shifts in the team channel.'],
  ['CHANGELOG.md', 'Changelog', '2w', 'Every release of the bark parser, newest first.'],
  ['vet-visits.md', 'Vet visits', '3w', 'Shots, checkups, and the one time someone ate a sock.'],
];

function hits(text: string, query: string): number[] | null {
  if (!query) return [];
  const at = text.toLowerCase().indexOf(query);
  if (at >= 0) return Array.from({ length: query.length }, (_, i) => at + i);
  const out: number[] = [];
  let from = 0;
  for (const ch of query) {
    const i = text.toLowerCase().indexOf(ch, from);
    if (i < 0) return null;
    out.push(i);
    from = i + 1;
  }
  return out;
}

export function pick(query: string, files: PickerFile[] = pickerFiles) {
  const rows = files
    .map((file, order) => {
      const inPath = hits(file[0], query);
      const inBoth = inPath ?? hits(`${file[0]} ${file[1]}`, query);
      if (!inBoth) return null;
      const tight = inBoth.length > 1 ? inBoth[inBoth.length - 1] - inBoth[0] : 0;
      return { file, order, hit: inPath ?? [], tight };
    })
    .filter((row) => row !== null);
  if (query) rows.sort((a, b) => a.tight - b.tight || a.order - b.order);
  return rows;
}

const pickerQuery = 'log';

const pickerRows = 6;
const TOTAL_FILES = 42;

type PickerStep = { shell?: string; key?: string; keyId?: string; q: string; sel?: number; ms: number };

const pickerSteps: PickerStep[] = [
  { shell: '', q: '', ms: 1000 },
  ...Array.from('mdd', (_, i) => ({ shell: 'mdd'.slice(0, i + 1), q: '', ms: 160 })),
  { shell: 'mdd', q: '', ms: 300 },
  { shell: 'mdd', key: 'Enter', q: '', ms: 350 },
  { key: 'Enter', q: '', ms: 1400 },
  ...Array.from(pickerQuery, (_, i) => ({ q: pickerQuery.slice(0, i + 1), ms: 170 })),
  { q: pickerQuery, ms: 1400 },
  { q: pickerQuery, sel: 1, key: '↓', keyId: 'down-1', ms: 1100 },
  { q: pickerQuery, sel: 2, key: '↓', keyId: 'down-2', ms: 1100 },
  { q: pickerQuery, sel: 1, key: '↑', keyId: 'up-1', ms: 1100 },
  { q: pickerQuery, sel: 0, key: '↑', keyId: 'up-2', ms: 1800 },
];

export function Marked({ text, at }: { text: string; at: number[] }) {
  return (
    <>
      {Array.from(text, (ch, i) =>
        at.includes(i) ? (
          <span key={i} className="mdd-bright">
            {ch}
          </span>
        ) : (
          ch
        ),
      )}
    </>
  );
}

export function FilePickerDemo() {
  const [frame, inView] = useInView<HTMLElement>();
  const { shell, key, keyId, q, sel = 0 } = useLoop(pickerSteps, PACE, inView, pickerSteps.find((s) => s.q === pickerQuery && !s.key));
  const rows = pick(q);
  const selected = rows[sel];
  const count = q ? `${rows.length} of ${TOTAL_FILES} files` : `${TOTAL_FILES} files`;
  const hints: Hint[] = [
    ['↑↓', 'move'],
    ['Enter', 'open'],
  ];
  return (
    <MddogFrame
      ref={frame}
      command={shell === undefined ? 'mdd' : undefined}
      label="A shell in ~/goodboy runs mdd, which opens mddog's file list. Typing log in its prompt narrows it to three files. The arrow keys move the selection down and back up, and the preview under the list follows it"
      cols={40}
      rows={17}
      className="lp-demo-picker"
      bar={shell === undefined ? <StatusBar left={null} hints={hints} pos={null} /> : null}
    >
      {shell !== undefined ? (
        <div className="mdd-term mdd-mono lp-shell">
          <span className="lp-shell-cwd">~/goodboy</span> <span className="lp-shell-sign">$</span> {shell}
          <span className="mdd-cursor lp-shell-cursor" />
        </div>
      ) : (
        <div className="mdd-term mdd-files">
          <div className="mdd-files-head mdd-mono">
            <span className="mdd-bright mdd-b">~/goodboy</span>
            <span className="mdd-dim">{count}</span>
          </div>
          <div className="mdd-mono">
            <span className="mdd-bright mdd-b">{'> '}</span>
            <span className="mdd-bright">{q}</span>
            <span className="mdd-cursor" />
          </div>
          <div className="mdd-files-rule mdd-mono" />
          <div className="lp-picker-list mdd-mono">
            {rows.slice(0, pickerRows).map(({ file: [path, , age], hit }, i) => (
              <div key={path} className={cn('lp-picker-row', i === sel && 'mdd-file-selected')}>
                <span />
                <span>
                  <Marked text={path} at={hit} />
                </span>
                <span className="mdd-dim">{age}</span>
              </div>
            ))}
          </div>
          <div className="mdd-files-rule mdd-mono">{selected && <span className="mdd-files-label lp-picker-label mdd-dim"> {selected.file[0]} </span>}</div>
          <div className="lp-picker-preview">
            {selected && (
              <Page>
                <p>{selected.file[3]}</p>
              </Page>
            )}
          </div>
        </div>
      )}
      <KeyPress id={keyId ?? key ?? 'none'} label={key} />
    </MddogFrame>
  );
}

const searchQuery = 'squirrel';

type SearchStep = { typed?: number; current: number; key?: string; keyId?: string | number; ms: number };

const searchSteps: SearchStep[] = [
  { current: -1, ms: 1000 },
  { typed: 0, current: -1, key: '/', keyId: 'slash', ms: 500 },
  ...Array.from(searchQuery, (_, i) => ({ typed: i + 1, current: -1, key: '/', keyId: 'slash', ms: 120 })),
  { typed: searchQuery.length, current: -1, ms: 500 },
  { current: 0, key: 'Enter', keyId: 'enter', ms: 1400 },
  { current: 1, key: 'n', keyId: 1, ms: 1200 },
  { current: 2, key: 'n', keyId: 2, ms: 1200 },
  { current: 3, key: 'n', keyId: 3, ms: 2200 },
];

export function SearchDemo() {
  const [frame, inView] = useInView<HTMLElement>();
  const { typed, current, key, keyId } = useLoop(searchSteps, PACE, inView, { ...searchSteps[searchSteps.length - 1], key: undefined, keyId: undefined });
  const t = (n: number) => (current < 0 ? searchQuery : <mark className={cn(n === current && 'mdd-current')}>{searchQuery}</mark>);
  const bar =
    typed !== undefined ? (
      <StatusBar
        left={
          <>
            /{searchQuery.slice(0, typed)}
            <span className="mdd-cursor lp-shell-cursor" />
          </>
        }
        hints={[
          ['Enter', 'find'],
          ['Esc', 'cancel'],
        ]}
        pos={null}
      />
    ) : current < 0 ? (
      <StatusBar
        left="incident.md"
        hints={[
          ['?', 'help'],
          ['/', 'find'],
        ]}
        pos={null}
      />
    ) : (
      <StatusBar left={`incident.md  "${searchQuery}" ${current + 1}/4`} hints={[['n/N', 'next']]} pos={null} />
    );
  return (
    <MddogFrame
      ref={frame}
      command="mdd incident.md"
      label="Find in page in mddog: squirrel is typed after /, then every match is highlighted, the current one in orange, and the count in the status bar"
      cols={40}
      rows={14}
      bar={bar}
    >
      <Page>
        <h2>What the {t(0)} did</h2>
        <p>
          A {t(1)} crossed the yard at 09:14. Every dog on call barked at once, and the build went red.
        </p>
        <p>
          The {t(2)} got away. We filed a {t(3)} report and napped.
        </p>
      </Page>
      <KeyPress id={keyId ?? 'none'} label={key} />
    </MddogFrame>
  );
}

function Label({ text, typed = 0 }: { text: string; typed?: number }) {
  return (
    <span className="lp-hint">
      {Array.from(text.toUpperCase(), (ch, i) => (
        <span key={i} className={cn(i < typed && 'lp-hint-typed')}>
          {ch}
        </span>
      ))}
    </span>
  );
}

const labelSteps: { stage: 'page' | 'labels' | 'opened'; ms: number }[] = [
  { stage: 'page', ms: 1400 },
  { stage: 'labels', ms: 2000 },
  { stage: 'opened', ms: 2600 },
];

export function LinkLabelsDemo() {
  const [frame, inView] = useInView<HTMLElement>();
  const { stage } = useLoop(labelSteps, PACE, inView, labelSteps[1]);
  const on = stage === 'labels';
  const target = (label: string, children: ReactNode) => (
    <span className="lp-target">
      {children}
      {on && <Label text={label} />}
    </span>
  );
  return (
    <MddogFrame
      ref={frame}
      command="mdd onboarding.md"
          label="Link labels in mddog: after f, each link, button, and details summary gets a yellow letter, and typing d opens the details"
      cols={40}
      rows={14}
      bar={<StatusBar left="onboarding.md" hints={[['f', 'labels']]} pos={null} />}
    >
      <Page>
        <h2>First day</h2>
        <p>
          Read the {target('s', <a>handbook</a>)} and the {target('a', <a>treat policy</a>)}, then say hi in the team channel.
        </p>
        <details open={stage === 'opened'}>
          <summary tabIndex={-1}>{target('d', <>What to bring</>)}</summary>
          <p>A laptop, a leash and a squeaky toy.</p>
        </details>
      </Page>
      <KeyPress id={stage} label={stage === 'labels' ? 'f' : stage === 'opened' ? 'd' : undefined} />
    </MddogFrame>
  );
}


type Spot = 'rest' | 'copy' | 'word' | 'expand' | 'center' | 'dcopy' | 'link';
type ClickStep = {
  id: number;
  at: Spot;
  frac?: number;
  drag?: boolean;
  press?: boolean;
  copied?: boolean;
  dcopied?: boolean;
  expanded?: boolean;
  keys?: boolean;
  ms: number;
};

const dragSteps: ClickStep[] = Array.from({ length: 8 }, (_, i) => ({ id: 10 + i, at: 'word', frac: (i + 1) / 8, drag: true, ms: 80 }));

const clickSteps: ClickStep[] = [
  { id: 0, at: 'rest', ms: 900 },
  { id: 1, at: 'copy', ms: 800 },
  { id: 2, at: 'copy', press: true, copied: true, ms: 800 },
  { id: 3, at: 'word', frac: 0, ms: 700 },
  ...dragSteps,
  { id: 20, at: 'word', frac: 1, ms: 500 },
  { id: 21, at: 'expand', ms: 800 },
  { id: 22, at: 'expand', press: true, expanded: true, ms: 1100 },
  { id: 23, at: 'center', press: true, ms: 500 },
  { id: 24, at: 'dcopy', ms: 700 },
  { id: 25, at: 'dcopy', press: true, dcopied: true, ms: 800 },
  { id: 26, at: 'link', ms: 800 },
  { id: 27, at: 'link', press: true, keys: true, ms: 1400 },
  { id: 28, at: 'rest', keys: true, ms: 600 },
];

const selectWord = 'mddog.dev';

export function ClickDemo() {
  const [frame, inView] = useInView<HTMLDivElement>();
  const step = useLoop(clickSteps, 1, inView, { ...clickSteps[2], press: false });
  const { stage, keep, pointer } = usePointer<Spot>(step);
  const hovering = (spot: Spot) => step.at === spot;
  const selected = step.at === 'word' ? Math.round((step.frac ?? 0) * selectWord.length) : 0;
  const bar = step.expanded ? (
    <StatusBar left="install.md" hints={[['Esc', 'back to the page']]} />
  ) : (
    <StatusBar
      left={step.copied ? ' Copied the code ' : step.dcopied ? ' Copied the diagram source ' : step.keys ? 'keys.md' : 'install.md'}
      hints={[['?', 'help']]}
    />
  );
  return (
    <div ref={frame} className="lp-click-watch">
    <MddogFrame
      command="mdd install.md"
          label="An mddog window where a pointer copies a code block, selects text in it, expands a diagram, copies its source, and follows a link to keys.md"
      cols={64}
      rows={17}
      bar={bar}
      className="lp-demo-click"
    >
      <div ref={stage} className="lp-click-stage">
        {step.expanded ? (
          <div className="mdd-expanded">
            <FlowSvg id="lp-click-arrow-big" />
          </div>
        ) : step.keys ? (
          <Page>
            <h2>Keys</h2>
            <table>
              <thead>
                <tr>
                  <th>Key</th>
                  <th>What it does</th>
                </tr>
              </thead>
              <tbody>
                {[
                  ['/', 'Find text on the page'],
                  ['t', 'Table of contents'],
                  ['f', 'Label every link'],
                  ['e', 'Edit in $EDITOR'],
                ].map(([key, label]) => (
                  <tr key={key}>
                    <td>
                      <kbd>{key}</kbd>
                    </td>
                    <td>{label}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </Page>
        ) : (
          <Page>
            <CodeBlock
              button={
                <span ref={keep('copy')} className={cn('mdd-copy mdd-live', hovering('copy') && 'lp-hovered')} data-copied={step.copied || undefined}>
                  {step.copied ? <CodeCopiedIcon /> : <CopyIcon />}
                  {step.copied ? <Tip>Copied!</Tip> : hovering('copy') && <Tip>Copy code to clipboard</Tip>}
                </span>
              }
            >
              <span className="mdd-line">
                curl -fsSL https://
                <span ref={keep('word')}>
                  {selected > 0 && <span className="mdd-sel">{selectWord.slice(0, selected)}</span>}
                  {selectWord.slice(selected)}
                </span>
                /install.sh | sh
              </span>
            </CodeBlock>
            <div className="mdd-diagram lp-click-diagram">
              <FlowSvg id="lp-click-arrow" />
              <div className="mdd-diagram-buttons">
                <span ref={keep('expand')} className={cn(hovering('expand') && 'lp-hovered')}>
                  <ExpandIcon />
                </span>
                <span ref={keep('dcopy')} className={cn(hovering('dcopy') && 'lp-hovered')} data-copied={step.dcopied || undefined}>
                  {step.dcopied ? <OcticonCheck /> : <OcticonCopy />}
                  {step.dcopied && <Tip>Copied!</Tip>}
                </span>
              </div>
            </div>
            <p>
              Then learn the{' '}
              <a ref={keep('link')} className={cn(hovering('link') && 'lp-hovered-link')}>
                keys
              </a>
              .
            </p>
          </Page>
        )}
        {pointer}
      </div>
    </MddogFrame>
    </div>
  );
}

const builtIn = [
  { name: 'github-light', swatch: ['#ffffff', '#0969da'] },
  { name: 'github-dark', swatch: ['#0d1117', '#4493f8'] },
  { name: 'obsidian-light', swatch: ['#ffffff', '#8a5cf5'] },
  { name: 'obsidian-dark', swatch: ['#1c1c1c', '#a68af9'] },
] as const;

const kennel = { name: 'kennel', swatch: ['#1b1610', '#f2a649'] } as const;

type ThemeName = (typeof builtIn)[number]['name'] | typeof kennel.name;

function useSiteDark() {
  const [dark, setDark] = useState<boolean | null>(null);
  useEffect(() => {
    const root = document.documentElement;
    const read = () => setDark(root.classList.contains('dark'));
    read();
    const watch = new MutationObserver(read);
    watch.observe(root, { attributes: true, attributeFilter: ['class'] });
    return () => watch.disconnect();
  }, []);
  return dark;
}

function ThemeOption({ name, swatch, checked, onPick, tag }: { name: ThemeName; swatch: readonly [string, string]; checked: boolean; onPick: (name: ThemeName) => void; tag?: string }) {
  return (
    <label className="lp-theme-option">
      <input type="radio" name="lp-theme" value={name} checked={checked} onChange={() => onPick(name)} />
      <span className="lp-theme-name">
        {name}
        {tag && <span className="lp-theme-tag">{tag}</span>}
      </span>
      <span className="lp-swatch" style={{ '--a': swatch[0], '--b': swatch[1] } as React.CSSProperties} aria-hidden />
    </label>
  );
}

export function ThemesDemo() {
  const dark = useSiteDark();
  const [picked, setPicked] = useState<ThemeName | null>(null);
  const shown: ThemeName | null = picked ?? (dark === null ? null : dark ? 'obsidian-dark' : 'obsidian-light');
  const onPick = (name: ThemeName) => setPicked(name);
  return (
    <div className="lp-themes">
      <fieldset className="lp-theme-list">
        <legend>Themes</legend>
        {builtIn.map((t) => (
          <ThemeOption key={t.name} name={t.name} swatch={t.swatch} checked={shown === t.name} onPick={onPick} />
        ))}
        <ThemeOption name={kennel.name} swatch={kennel.swatch} checked={shown === kennel.name} onPick={onPick} tag="custom" />
      </fieldset>
      <div className="lp-theme-screen">
        <MddogFrame
          command="mdd standup.md"
          label={`standup.md in mddog's ${shown ?? 'obsidian'} theme`}
          theme={picked ?? 'obsidian'}
          cols={68}
          rows={22}
          bar={<StatusBar left="standup.md" hints={[['T', 'themes'], ['?', 'help']]} />}
        >
          <Page>
            <h1>Standup</h1>
            <p>
              Select a theme from the list to preview it here. Here's a <a>link</a>, <strong>bold text</strong>, and{' '}
              <code>inline code</code>.
            </p>
            <ul className="mdd-tasks">
              <li>
                <Check done />
                Fix the bark parser
              </li>
              <li>
                <Check done />
                Review PR #42
              </li>
              <li>
                <Check />
                Nap
              </li>
            </ul>
            <Alert kind="note">
              <p>Standup starts after walkies.</p>
            </Alert>
            <CodeBlock>
              <span className="mdd-line">
                <span className="pl-k">let</span> treats <span className="pl-k">=</span> <span className="pl-c1">3</span>;{' '}
                <span className="lp-pl-comment">// per merged PR</span>
              </span>
            </CodeBlock>
          </Page>
        </MddogFrame>
      </div>
    </div>
  );
}

export const PACE = 0.7;

function drawField(el: HTMLCanvasElement, time: number) {
  const ctx = el.getContext('2d');
  if (!ctx) return;
  const glyphs = ['·', '-', '+', '*'];
  const dpr = Math.min(2, window.devicePixelRatio || 1);
  const width = el.clientWidth;
  const height = el.clientHeight;
  const w = Math.round(width * dpr);
  const h = Math.round(height * dpr);
  if (el.width !== w || el.height !== h) {
    el.width = w;
    el.height = h;
  }
  const ink = getComputedStyle(document.documentElement).getPropertyValue('--color-fd-foreground').trim() || '#000';
  const t = time * 0.45;
  const cell = 14;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, width, height);
  ctx.font = '11px ui-monospace, SFMono-Regular, Menlo, monospace';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillStyle = ink;
  const cx = width / 2;
  const cy = height * 0.42;
  for (let y = cell / 2; y < height; y += cell) {
    const fade = Math.min(1, (height - y) / (height * 0.35));
    for (let x = cell / 2; x < width; x += cell) {
      const dx = (x - cx) / (width * 0.3);
      const dy = (y - cy) / (height * 0.36);
      const calm = Math.min(1, 0.2 + (dx * dx + dy * dy) * 0.55);
      const wave = (Math.sin(x * 0.012 + t * 0.35) + Math.sin(y * 0.018 - t * 0.25) + Math.sin((x * 0.6 + y) * 0.01 + t * 0.2) + 3) / 6;
      const grain = Math.abs(Math.sin(x * 12.9898 + y * 78.233) * 43758.5453) % 1;
      const v = wave * calm * fade + (grain - 0.5) * 0.18;
      if (v < 0.42) continue;
      const level = Math.min(glyphs.length - 1, Math.floor((v - 0.42) / 0.07));
      ctx.globalAlpha = Math.min(0.16, 0.045 + level * 0.035);
      ctx.fillText(glyphs[level], x, y);
    }
  }
  ctx.globalAlpha = 1;
}

type FieldCanvas = HTMLCanvasElement & { fieldStop?: () => void; fieldShown?: boolean };

function startField(el: FieldCanvas, draw: (el: HTMLCanvasElement, time: number) => void) {
  if (el.fieldStop || getComputedStyle(el).position !== 'absolute') return;
  const still = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  const paint = () => draw(el, performance.now() / 1000);
  let visible = true;
  let frame = 0;
  let last = 0;
  const tick = (now: number) => {
    if (!visible) return;
    frame = requestAnimationFrame(tick);
    if (now - last < 90) return;
    last = now;
    paint();
  };
  paint();
  if (!el.fieldShown) el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 300, easing: 'ease-out' });
  el.fieldShown = true;
  const size = new ResizeObserver(paint);
  size.observe(el);
  const theme = new MutationObserver(paint);
  theme.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] });
  const seen = new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    cancelAnimationFrame(frame);
    if (visible && !still) frame = requestAnimationFrame(tick);
  });
  seen.observe(el);
  el.fieldStop = () => {
    cancelAnimationFrame(frame);
    size.disconnect();
    theme.disconnect();
    seen.disconnect();
    el.fieldStop = undefined;
  };
}

const fieldScript = `(${startField.toString()})(document.currentScript.previousElementSibling, ${drawField.toString()})`;

export function HeroField() {
  const canvas = useRef<FieldCanvas>(null);
  useEffect(() => {
    const el = canvas.current;
    if (!el) return;
    startField(el, drawField);
    return () => el.fieldStop?.();
  }, []);
  return (
    <>
      <canvas ref={canvas} className="lp-field" aria-hidden />
      <script dangerouslySetInnerHTML={{ __html: fieldScript }} />
    </>
  );
}
