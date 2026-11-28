"use client";
// Pictures for crops and machines, shared by onboarding, "Add field", "Edit field", the field list and the rotation cards:
// a farmer recognises a sunflower faster than the word "Sunflower" in a dropdown.
// Crop drawings are the site icons in /icons (apps/web/public/icons, also served by the desktop app). They are drawn
// through a CSS mask, so they take the text colour and work in light and dark mode.
import { ArrowRight, Check, HelpCircle } from "lucide-react";
import { useState, type CSSProperties, type ReactNode } from "react";
import type { CropId, Equipment, Rotation } from "@/lib/engine/types";
import { useT } from "@/lib/i18n";
import { FARM_CROPS } from "@/lib/store/farm";
import { cn } from "@/lib/utils";

/** A colour per crop (field colour at its best moment), used as a soft tint behind the drawing. */
export const CROP_TINT: Record<CropId | "rye", string> = {
  maize: "#d9a521", wheat: "#c8913a", barley: "#b59a5b", sunflower: "#e0b01a", rapeseed: "#a8b81e",
  soybean: "#5f9a3b", pea: "#3f9a5a", sorghum: "#b5552f", millet: "#c27b2e", fallow: "#8a6a4f", rye: "#7f8f4a",
};

export function CropIcon({ crop, className, style }: { crop: CropId | "rye"; className?: string; style?: CSSProperties }) {
  const url = `url(/icons/${crop}.svg)`;
  return (
    <span aria-hidden className={cn("inline-block shrink-0 bg-current", className)}
      style={{ maskImage: url, WebkitMaskImage: url, maskSize: "contain", WebkitMaskSize: "contain", maskRepeat: "no-repeat", WebkitMaskRepeat: "no-repeat", maskPosition: "center", WebkitMaskPosition: "center", ...style }} />
  );
}

/** Crop drawing on a tinted disc. */
export function CropBadge({ crop, size = 40, className, title }: { crop: CropId | null; size?: number; className?: string; title?: string }) {
  if (!crop) {
    return (
      <span title={title} className={cn("grid shrink-0 place-items-center rounded-full border border-dashed border-line-strong bg-surface-2 text-fg-subtle", className)} style={{ width: size, height: size }}>
        <HelpCircle style={{ width: size * 0.5, height: size * 0.5 }} aria-hidden />
      </span>
    );
  }
  const tint = CROP_TINT[crop];
  return (
    <span title={title} className={cn("grid shrink-0 place-items-center rounded-full", className)}
      style={{ width: size, height: size, background: `color-mix(in oklab, ${tint} 18%, var(--surface))`, color: `color-mix(in oklab, ${tint} 75%, var(--fg))` }}>
      <CropIcon crop={crop} style={{ width: size * 0.6, height: size * 0.6 }} />
    </span>
  );
}

/** A big tappable crop tile (picture + name). */
export function CropTile({ crop, selected, onClick, label, size = "md" }: { crop: CropId | null; selected: boolean; onClick(): void; label: string; size?: "sm" | "md" }) {
  const sm = size === "sm";
  return (
    <button type="button" role="radio" aria-checked={selected} onClick={onClick}
      className={cn(
        "relative flex flex-col items-center justify-start gap-1.5 rounded-2xl border-2 bg-surface text-center transition-all hover:-translate-y-0.5 hover:shadow-[var(--shadow)] focus-visible:outline-offset-2 active:scale-[0.97]",
        sm ? "px-1 pb-2 pt-2.5" : "px-1.5 pb-2.5 pt-3",
        selected ? "border-primary bg-primary-soft" : "border-line hover:border-line-strong",
      )}>
      {selected && <span className="absolute right-1.5 top-1.5 grid size-4 place-items-center rounded-full bg-primary text-primary-fg"><Check className="size-3" aria-hidden /></span>}
      <CropBadge crop={crop} size={sm ? 36 : 46} />
      <span className={cn("line-clamp-2 leading-tight", sm ? "text-[11px]" : "text-xs font-medium")}>{label}</span>
    </button>
  );
}

/** Grid of crop tiles; `allowUnknown` adds "Not sure". */
export function CropGrid({ value, onChange, allowUnknown, label, crops = FARM_CROPS, size }: {
  value: CropId | null; onChange(c: CropId | null): void; allowUnknown?: boolean; label: string; crops?: CropId[]; size?: "sm" | "md";
}) {
  const t = useT();
  return (
    <div role="radiogroup" aria-label={label} className={cn("grid gap-2", size === "sm" ? "grid-cols-[repeat(auto-fill,minmax(76px,1fr))]" : "grid-cols-[repeat(auto-fill,minmax(92px,1fr))]")}>
      {allowUnknown && <CropTile size={size} crop={null} label={t("kit.not_sure")} selected={value == null} onClick={() => onChange(null)} />}
      {crops.map((c) => <CropTile size={size} key={c} crop={c} label={t(`crops.${c}`)} selected={value === c} onClick={() => onChange(c)} />)}
    </div>
  );
}

/** Calendar year of "this year" in the crop timeline. */
export const seasonYear = (d = new Date()) => d.getFullYear();

/**
 * The field's crops as a timeline of real years (3 years ago … this year). Tap a year, then tap its crop. History is
 * oldest first, like `Field.history`.
 */
export function CropTimeline({ history, crop, onChange, compact, idPrefix = "tl" }: {
  history: (CropId | null)[]; crop: CropId; onChange(p: { history?: (CropId | null)[]; crop?: CropId }): void; compact?: boolean; idPrefix?: string;
}) {
  const t = useT();
  const year = seasonYear();
  const slots = [...history.map((c, i) => ({ i, c, year: year - (history.length - i) })), { i: -1, c: crop as CropId | null, year }];
  const [open, setOpen] = useState<number>(-1); // the slot being edited: -1 = this year
  const active = slots.find((s) => s.i === open) ?? slots[slots.length - 1];
  const set = (c: CropId | null) => {
    if (active.i === -1) { if (c) onChange({ crop: c }); }
    else onChange({ history: history.map((h, j) => (j === active.i ? c : h)) });
    // after a choice, move on to the next older unknown year (the natural order when you remember backwards)
    const idx = slots.findIndex((s) => s.i === active.i);
    const prev = slots.slice(0, idx).reverse().find((s) => s.c == null);
    if (prev && c) setOpen(prev.i);
  };
  return (
    <div className="flex flex-col gap-3">
      <ol className="flex items-stretch gap-1" aria-label={t("kit.timeline")}>
        {slots.map((s, k) => {
          const on = s.i === active.i;
          const now = s.i === -1;
          return (
            <li key={s.i} className="flex min-w-0 flex-1 items-center gap-1">
              <button type="button" id={`${idPrefix}-y${s.year}`} aria-pressed={on} onClick={() => setOpen(s.i)}
                className={cn(
                  "flex min-w-0 flex-1 flex-col items-center gap-1 rounded-2xl border-2 px-1 transition-colors",
                  compact ? "py-2" : "py-3",
                  on ? "border-primary bg-primary-soft" : "border-transparent hover:bg-surface-2",
                )}>
                <span className={cn("num text-xs", now ? "font-semibold text-primary" : "text-fg-muted")}>{s.year}</span>
                <CropBadge crop={s.c} size={compact ? 38 : 48} />
                <span className={cn("w-full truncate text-center text-[11px] leading-tight", s.c ? "text-fg" : "text-fg-subtle")}>
                  {s.c ? t(`crops.${s.c}`) : t("kit.not_sure")}
                </span>
                <span className={cn("text-[10px] uppercase tracking-wide", now ? "font-semibold text-primary" : "text-fg-subtle")}>{now ? t("kit.this_year") : k === slots.length - 2 ? t("kit.last_year") : " "}</span>
              </button>
              {k < slots.length - 1 && <ArrowRight className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />}
            </li>
          );
        })}
      </ol>
      <div className="rounded-2xl border border-line bg-surface-2/60 p-3">
        <p className="mb-2 text-sm font-medium">{active.i === -1 ? t("kit.pick_now", { year: active.year }) : t("kit.pick_year", { year: active.year })}</p>
        <CropGrid size={compact ? "sm" : "md"} value={active.c} onChange={set} allowUnknown={active.i !== -1} label={t("kit.pick_year", { year: active.year })} />
      </div>
    </div>
  );
}

/** A rotation as a chain of crop pictures (with the rye cover crop as a small badge). */
export function RotationChain({ rotation, size = 26, className, showNames, label }: {
  rotation: Rotation | CropId[]; size?: number; className?: string; showNames?: boolean; label?: ReactNode;
}) {
  const t = useT();
  const steps = (rotation as (Rotation[number] | CropId)[]).map((s) => (typeof s === "string" ? { crop: s, cover: false } : s));
  const text = steps.map((s) => t(`crops.${s.crop}`) + (s.cover ? ` + ${t("inputs.cover_short")}` : "")).join(" → ");
  return (
    <span className={cn("inline-flex min-w-0 flex-wrap items-center gap-1", className)} role="img" aria-label={typeof label === "string" ? label : text} title={text}>
      {steps.map((s, i) => (
        <span key={i} className="inline-flex items-center gap-1">
          <span className="relative inline-flex items-center gap-1">
            <CropBadge crop={s.crop} size={size} />
            {s.cover && <span className="absolute -bottom-0.5 -right-1 rounded-full ring-2 ring-surface"><CropRye size={Math.round(size * 0.55)} /></span>}
            {showNames && <span className="text-xs">{t(`crops.${s.crop}`)}</span>}
          </span>
          {i < steps.length - 1 && <ArrowRight className="size-3 text-fg-subtle" aria-hidden />}
        </span>
      ))}
    </span>
  );
}

function CropRye({ size }: { size: number }) {
  const tint = CROP_TINT.rye;
  return (
    <span className="grid place-items-center rounded-full" style={{ width: size, height: size, background: `color-mix(in oklab, ${tint} 30%, var(--surface))`, color: tint }}>
      <CropIcon crop="rye" style={{ width: size * 0.7, height: size * 0.7 }} />
    </span>
  );
}

// ---------- machines ----------
const EQ_PATHS: Record<Equipment, ReactNode> = {
  // tractor pulling a planter with seed units
  row_planter: <><circle cx="6" cy="16" r="3" /><circle cx="14" cy="17" r="2" /><path d="M3 16V9h6l2 4h4v4" /><path d="M9 9V6h-3" /><path d="M16 14h5M18 14v4M21 14v4" /></>,
  // seed hopper on a drill with coulters
  grain_drill: <><path d="M4 8h16l-2 5H6z" /><path d="M6 13v3M10 13v3M14 13v3M18 13v3" /><path d="M5 19h14" /><circle cx="8" cy="5.5" r="1" /><circle cx="12" cy="5" r="1" /><circle cx="16" cy="5.5" r="1" /></>,
  // combine header with snouts
  corn_header: <><path d="M3 15h18v3H3z" /><path d="M5 15l1.5-5L8 15M10 15l1.5-5L13 15M15 15l1.5-5L18 15" /><path d="M12 8V4" /></>,
  // header with trays and a sunflower
  sunflower_header: <><path d="M3 16h18v3H3z" /><path d="M5 16v-2h3v2M10.5 16v-2h3v2M16 16v-2h3v2" /><circle cx="12" cy="7" r="2" /><path d="M12 3v1M12 10v1M8 7h1M15 7h1M9.2 4.2l.7.7M14.1 9.1l.7.7M9.2 9.8l.7-.7M14.1 4.9l.7-.7" /></>,
  // pivot irrigation arm with drops
  irrigation: <><path d="M3 9h18" /><path d="M5 9l2 4M10 9l2 4M15 9l2 4" /><path d="M3 9V6M21 9V6" /><path d="M7 17c0 1.1-.9 2-2 2s-2-.9-2-2c0-1.4 2-3.5 2-3.5S7 15.6 7 17zM14 18c0 1.1-.9 2-2 2s-2-.9-2-2c0-1.4 2-3.5 2-3.5s2 2.1 2 3.5zM21 17c0 1.1-.9 2-2 2s-2-.9-2-2c0-1.4 2-3.5 2-3.5s2 2.1 2 3.5z" /></>,
};

export function EquipmentIcon({ id, className }: { id: Equipment; className?: string }) {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round" aria-hidden className={cn("size-5 shrink-0", className)}>
      {EQ_PATHS[id]}
    </svg>
  );
}
