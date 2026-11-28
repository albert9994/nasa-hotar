"use client";
// "Edit field": rename it, correct what was grown (picture timeline), give your usual yields so the numbers are about
// this field and not the county average, and choose which rotation plan the analysis follows.
import { useEffect, useMemo, useState } from "react";
import { X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { NumberInput } from "@/components/ui/number-input";
import { CropBadge, CropTimeline, RotationChain } from "@/components/crops/crop-kit";
import { useOutlook } from "@/lib/data/use-outlook";
import type { CropId } from "@/lib/engine/types";
import { useLocale, useT } from "@/lib/i18n";
import { deriveRotation, useFarm, type Field } from "@/lib/store/farm";
import { cn } from "@/lib/utils";
import { fieldInputCls } from "./add-field-dialog";

export function EditFieldDialog({ field, onClose }: { field: Field; onClose(): void }) {
  const t = useT();
  const locale = useLocale((s) => s.locale);
  const updateField = useFarm((s) => s.updateField);
  const outlook = useOutlook();
  const [name, setName] = useState(field.name);
  const [crop, setCrop] = useState<CropId>(field.crop);
  const [history, setHistory] = useState<(CropId | null)[]>(field.history);
  const [myYields, setMyYields] = useState<Partial<Record<CropId, number>>>(field.myYields ?? {});
  const fromYears = useMemo(() => deriveRotation(history, crop), [history, crop]);
  const same = (a: CropId[], b: CropId[]) => a.length === b.length && a.every((c, i) => c === b[i]);
  const differs = !same(fromYears, field.rotation);
  const [plan, setPlan] = useState<"keep" | "years">("keep");

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") onClose(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const normals: Partial<Record<CropId, number>> = {};
  if (outlook.state === "ok") for (const [c, co] of Object.entries(outlook.data.crops)) if (co?.history.length) normals[c as CropId] = co.history[co.history.length - 1].normal;
  const yieldCrops = [...new Set<CropId>([crop, ...field.rotation, ...fromYears])].filter((c) => c !== "fallow");
  const nf = (v: number) => v.toLocaleString(locale === "ro" ? "ro-RO" : "en-US", { maximumFractionDigits: 1 });

  function save() {
    const rotation = differs && plan === "years" ? fromYears : field.rotation;
    const yieldFactor: Partial<Record<CropId, number>> = {};
    for (const [c, y] of Object.entries(myYields)) {
      const n = normals[c as CropId];
      if (y && n) yieldFactor[c as CropId] = Math.round((y / n) * 1000) / 1000;
    }
    updateField(field.id, {
      name: name.trim() || field.name, crop, history, rotation,
      covers: rotation === field.rotation ? field.covers : undefined,
      myYields, yieldFactor,
    });
    onClose();
  }

  return (
    <div className="fixed inset-0 z-50 grid place-items-center bg-scrim p-6 backdrop-blur-[2px]" role="dialog" aria-modal="true" aria-label={t("kit.edit_title")}
      onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="flex max-h-full w-full max-w-[760px] flex-col overflow-hidden rounded-[var(--radius)] border border-line bg-surface shadow-[var(--shadow-lg)]">
        <header className="flex items-start justify-between gap-3 border-b border-line px-6 py-4">
          <div>
            <h2 className="text-lg font-semibold tracking-tight">{t("kit.edit_title")}</h2>
            <p className="mt-0.5 text-sm text-fg-muted">{t("kit.edit_body")}</p>
          </div>
          <button type="button" aria-label={t("common.close")} onClick={onClose} className="grid size-8 shrink-0 place-items-center rounded-lg text-fg-muted hover:bg-surface-2 hover:text-fg"><X className="size-4" aria-hidden /></button>
        </header>
        <div className="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto px-6 py-5">
          <label className="flex flex-col gap-1.5 text-sm font-medium">{t("onboarding.fieldName")}
            <input className={cn(fieldInputCls, "max-w-sm font-normal")} value={name} onChange={(e) => setName(e.target.value)} />
          </label>

          <section>
            <h3 className="mb-2 text-sm font-medium">{t("onboarding.cropsTitle")}</h3>
            <CropTimeline idPrefix="edit" history={history} crop={crop} onChange={(p) => { if (p.crop) setCrop(p.crop); if (p.history) setHistory(p.history); }} />
          </section>

          {differs && (
            <section>
              <h3 className="mb-2 text-sm font-medium">{t("kit.plan_title")}</h3>
              <div className="grid gap-2 sm:grid-cols-2" role="radiogroup" aria-label={t("kit.plan_title")}>
                {(["keep", "years"] as const).map((k) => (
                  <button key={k} type="button" role="radio" aria-checked={plan === k} onClick={() => setPlan(k)}
                    className={cn("flex flex-col items-start gap-2 rounded-2xl border-2 p-3 text-left text-sm", plan === k ? "border-primary bg-primary-soft" : "border-line hover:border-line-strong")}>
                    <span className="font-medium">{t(k === "keep" ? "kit.plan_keep" : "kit.plan_years")}</span>
                    <RotationChain rotation={k === "keep" ? field.rotation.map((crop, i) => ({ crop, cover: !!field.covers?.[i] })) : fromYears} size={26} />
                  </button>
                ))}
              </div>
            </section>
          )}

          <section>
            <h3 className="text-sm font-medium">{t("kit.my_yields")}</h3>
            <p className="mb-3 mt-0.5 text-xs text-fg-muted">{t("kit.my_yields_body")}</p>
            <ul className="grid gap-2 sm:grid-cols-2">
              {yieldCrops.map((c) => (
                <li key={c} className="flex items-center gap-3 rounded-xl border border-line p-2.5">
                  <CropBadge crop={c} size={34} />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-medium">{t(`crops.${c}`)}</p>
                    <p className="text-xs text-fg-muted">{normals[c] ? t("kit.county_normal", { v: nf(normals[c]!) }) : t("kit.county_none")}</p>
                  </div>
                  <NumberInput className="w-28" min={0} max={30} decimals={1} allowEmpty suffix="t/ha" aria-label={t("kit.my_yield_for", { crop: t(`crops.${c}`) })}
                    placeholder={normals[c] ? nf(normals[c]!) : "—"} disabled={!normals[c]}
                    value={myYields[c] ?? null} onValueChange={(v) => setMyYields((m) => { const n = { ...m }; if (v == null || v <= 0) delete n[c]; else n[c] = v; return n; })} />
                </li>
              ))}
            </ul>
          </section>
        </div>
        <footer className="flex justify-end gap-2 border-t border-line px-6 py-3">
          <Button variant="outline" onClick={onClose}>{t("common.cancel")}</Button>
          <Button onClick={save}>{t("common.save")}</Button>
        </footer>
      </div>
    </div>
  );
}
