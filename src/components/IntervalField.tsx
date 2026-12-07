import { useState } from 'react';
import { Icon } from './common';
import { useT } from '../lib/i18n';
import { INTERVAL_UNITS, MIN_INTERVAL, bestUnit, intervalProblem, parseInterval, type IntervalUnit } from '../lib/watch';

/** State of a number-plus-unit interval field. */
export function useInterval(initialMinutes: number) {
  const first = bestUnit(initialMinutes);
  const [raw, setRaw] = useState(String(first.value));
  const [unit, setUnit] = useState<IntervalUnit>(first.unit);
  return { raw, setRaw, unit, setUnit, minutes: parseInterval(raw, unit), problem: intervalProblem(raw, unit) };
}
export type IntervalState = ReturnType<typeof useInterval>;

/** A number and a unit (分 / 時間 / 日), valid from 15 minutes to 366 days; the problem is shown inline. */
export function IntervalField({ s, id, showError = true }: { s: IntervalState; id: string; showError?: boolean }) {
  const t = useT();
  const errKey = s.problem === 'format' ? 'watch.err.interval' : s.problem === 'min' ? 'watch.err.intervalMin' : 'watch.err.intervalMax';
  return (
    <div>
      <div className="flex flex-wrap items-center gap-2">
        <input id={id} inputMode="numeric" className="input tnum w-24" value={s.raw} onChange={(e) => s.setRaw(e.target.value)} aria-invalid={s.problem !== null} />
        <select id={`${id}-unit`} className="input" value={s.unit} onChange={(e) => s.setUnit(e.target.value as IntervalUnit)} aria-label={t('watch.unit.label')}>
          {INTERVAL_UNITS.map((u) => (
            <option key={u} value={u}>
              {t(`watch.unit.${u}`)}
            </option>
          ))}
        </select>
      </div>
      {showError && s.problem && (
        <div className="mt-1 flex items-center gap-1 text-[12px] text-err" role="alert">
          <Icon name="alert" size={12} />
          {t(errKey, { min: MIN_INTERVAL })}
        </div>
      )}
    </div>
  );
}
