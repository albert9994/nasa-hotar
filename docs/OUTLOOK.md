# Harvest outlook

The app's first tab ("Harvest outlook" / "Recolta") tells a farmer, per crop, in plain words:

1. **this season's harvest**: once the season's weather is in, an estimate with an 80 % range, against a normal year,
   with the chance of a bad year (under 85 % of normal). Official statistics come months later;
2. **a planning number for next season**: the trend plus how past weather years would play out, with the range to plan
   for. It says openly that nobody can forecast next summer's weather, so it is a range, not a promise;
3. **what it could be worth**: the planning number times next year's expected price (the quant engine's price model,
   started from where the market ended last year, `EXPERIMENTS.md` item 7), in the farmer's currency;
4. **how far to trust it**: the same method re-run on every past year of *that* region as if the outcome were unknown:
   how often the real yield landed in the range, and the typical miss next to "assume a normal year".

A field without official statistics of its own uses the nearest region within 150 km and says so; further away there
is no outlook.

## Where the numbers come from

`hotar-outlook` (`crates/hotar-bench/src/bin/hotar-outlook.rs`) runs the **benchmarked models with the benchmark's own
constants** (the hybrid's hyper-parameters are read from `docs/backtest_all.json` -> `tuning.selected`) and writes
`apps/web/public/data/outlook/<region>.json` plus `outlook/index.json`:

| card | model | benchmark, 123 regions |
|---|---|---|
| this season, after day 300 | `hotar-hybrid`, end of season | skill 0.34 [0.23, 0.45]; 80 % range held 75.5 % |
| this season, mid-season | `hotar-hybrid`, in-season | skill 0.32 [0.22, 0.44] |
| next season | `hotar-fao56`, pre-season | no skill over the trend; 80 % range held 77.6 % |

The track records in the files reproduce those benchmark figures case for case (5758 region-crop-years; 75.5 % and
77.6 % inside the range), which checks that the generator runs the benchmarked code.

This season's weather is kept **out of the farm packs** (the quant engine replays whole record years): it lives in
`layers/<id>/weather_current.json` and the generator pads the missing days of the year in memory with the previous year's
(days no estimate of this season reads: the end-of-season estimate needs 300 observed days, the in-season one only the
days up to the crop's cutoff).

## Refreshing it

```bash
pipeline/.venv/bin/python -m pipeline.outlook.fetch_current   # this year's NASA POWER weather, every region (~1 min)
cargo run --release -p hotar-bench --bin hotar-outlook         # outlooks for every region (~10 s)
pipeline/.venv/bin/python -m pipeline.manifest                 # data manifest
```

Weekly during the season is enough (NASA POWER's near-real-time feed lags about two days). After new official yields
are added to `validation/`, the same three steps move every region on by a year. Once a year, when the World Bank
publishes the new annual prices, re-run `python -m pipeline.quant.calibrate` too.

## Where the app uses it

The outlook is not only a tab. The same region file (`lib/data/use-outlook.ts`) feeds:

* **the field simulator itself**: a field the farmer draws gets a live NASA POWER + SoilGrids pack that was never
  checked against real harvests. On first load (`lib/data/calibrate.ts`) the nearest outlook region's official yields
  are replayed on the field's own weather with the engine's `validate`, and each crop's yield level (`meta.calib`) and
  year-to-year spread (`meta.yieldVar`) are set with the same formulas as `examples/calibrate_yields.rs`
  (recent ten official years, log-ratio shrunk by n/(n+5), 0.5..2.0). The calibrated pack is cached with
  `meta.calibFrom`, so income, bad years, margins and rotation picks all sit on the county's real yield level;
* **the farmer's usual yields** ("Edit field"): usual / county normal per crop multiplies `calib` for that field and
  scales every outlook number, so "county average" becomes "this field";
* **"Next season on this field"** (overview card and every rotation card): the next crop from the field's real past
  crops (`lib/data/next-crop.ts`, which also checks the rotation break rules against those years), its planning range,
  and the money left after that crop's costs at next year's expected price;
* **"What needs attention"**: a season tracking below normal, a rotation-rule break next season, and a next crop that
  would lose money at the expected price;
* **the advisor and its template**: `outlook` and `nextSeason` blocks in the fact sheet (`hotar_core::explain`), so the
  LLM can talk about them and every number in its answer is still checked against the sheet;
* **the farm report**: a "next season" column per field.

One word, one meaning: a *bad year* is a year that loses money (the farmer's tolerance); a *poor harvest* is a harvest
under 85 % of a normal one (the outlook). Money on the outlook is shown after the crop's costs, like everywhere else.

## Limits

* Mid-season estimates exist only from the crop's cutoff day (14 June for winter crops, 24 July for summer crops), the
  point the benchmark tested; before that, the planning range is the honest answer.
* CY-Bench regions' official yields stop in 2018-2023, so their trend is extrapolated over more years.
* No NDVI for the current year yet (the in-season NDVI adjustment of the benchmark is off for it).
* County averages, not a field: a well-managed field sits above them, a poor one below; the range is the county's.
