import { useId } from 'react';
import { DirField, Field } from './common';
import { useT } from '../lib/i18n';

export interface PackageForm {
  destDir: string;
  name: string;
  password: string;
  autoStart: boolean;
}

export function PackageFields({
  value,
  onChange,
  onNameEdited,
  recent,
}: {
  value: PackageForm;
  onChange: (v: PackageForm) => void;
  onNameEdited: () => void;
  recent: string[];
}) {
  const t = useT();
  const id = useId();
  return (
    <div>
      <Field label={t('dest.label')} htmlFor={`${id}-dir`}>
        <DirField id={`${id}-dir`} value={value.destDir} onChange={(destDir) => onChange({ ...value, destDir })} recent={recent} />
      </Field>
      <Field label={t('pkg.name')} htmlFor={`${id}-name`}>
        <input
          id={`${id}-name`}
          className="input selectable w-full"
          value={value.name}
          onChange={(e) => {
            onNameEdited();
            onChange({ ...value, name: e.target.value });
          }}
          spellCheck={false}
          autoComplete="off"
        />
      </Field>
      <Field label={t('pkg.password')} htmlFor={`${id}-pw`}>
        <input
          id={`${id}-pw`}
          className="input selectable w-full"
          value={value.password}
          onChange={(e) => onChange({ ...value, password: e.target.value })}
          placeholder={t('pkg.passwordHint')}
          spellCheck={false}
          autoComplete="off"
        />
      </Field>
      <div className="grid grid-cols-[110px_minmax(0,1fr)] gap-x-3">
        <span />
        <label className="flex items-center gap-2">
          <input type="checkbox" checked={value.autoStart} onChange={(e) => onChange({ ...value, autoStart: e.target.checked })} />
          {t('pkg.startNow')}
        </label>
      </div>
    </div>
  );
}
