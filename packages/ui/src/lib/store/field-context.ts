"use client";
// What the analysis panels know about the real field behind the analysis (desktop/mobile farm): the crop in the ground,
// the crops of past years and the farmer's usual yields. Empty on the website's single-pack demo (/app), where the
// panels fall back to the rotation alone.
import { create } from "zustand";
import type { CropId } from "@/lib/engine/types";

export interface FieldContext {
  fieldId: string | null;
  /** crop grown this year */
  crop: CropId | null;
  /** past years, oldest first (null = unknown) */
  history: (CropId | null)[];
  myYields: Partial<Record<CropId, number>>;
}

export const useFieldContext = create<FieldContext & { set(c: Partial<FieldContext>): void; clear(): void }>((set) => ({
  fieldId: null, crop: null, history: [], myYields: {},
  set: (c) => set(c),
  clear: () => set({ fieldId: null, crop: null, history: [], myYields: {} }),
}));

/** Saves a rotation the farmer chose ("Make this my rotation") on the field it was chosen for, so it survives a reload
 *  and shows in the field list. No-op on the website demo, which has no farm. */
export async function saveRotationToField(rot: { crop: CropId; cover: boolean }[]): Promise<boolean> {
  const id = useFieldContext.getState().fieldId;
  if (!id) return false;
  const { useFarm } = await import("./farm");
  const farm = useFarm.getState();
  if (!farm.fields.some((f) => f.id === id)) return false;
  farm.updateField(id, { rotation: rot.map((s) => s.crop), covers: rot.map((s) => s.cover) });
  return true;
}
