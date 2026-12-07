import { useId, type ReactNode } from 'react';
import { DirField, Field } from './common';
import { useT } from '../lib/i18n';
import { previewPackageDir } from '../lib/packageDest';

export interface PackageForm {
  destDir: string;
  name: string;
  password: string;
  autoStart: boolean;
  /** Save into `<destDir>/<name>`. */
  subfolder: boolean;
}

export function PackageFields({
  value,
  onChange,
  onNameEdited,
  recent,
  children,
  disabled = false,
}: {
  value: PackageForm;
  onChange: (v: PackageForm) => void;
  onNameEdited: () => void;
  recent: string[];
  /** Extra rows at the end of the settings area (the add dialog's watch interval). */
  children?: ReactNode;
  /** Read-only (the add dialog after the links were added). */
  disabled?: boolean;
}) {
  const t = useT();
  const id = useId();
  return (
    <div>
      <fieldset disabled={disabled} className="m-0 min-w-0 border-0 p-0">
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
      <div className="grid grid-cols-[128px_minmax(0,1fr)] gap-x-3">
        <span />
        <div className="min-w-0">
          <label className="flex items-center gap-2">
            <input type="checkbox" checked={value.autoStart} onChange={(e) => onChange({ ...value, autoStart: e.target.checked })} />
            {t('pkg.startNow')}
          </label>
          <label className="mt-1 flex items-center gap-2">
            <input type="checkbox" checked={value.subfolder} onChange={(e) => onChange({ ...value, subfolder: e.target.checked })} />
            {t('pkg.subfolder')}
          </label>
          <div className="mt-1 text-[12px] text-muted" data-testid="pkg-destination">
            <div className="selectable break-all font-mono">{t('pkg.willSave', { path: previewPackageDir(value.destDir, value.name, value.subfolder) || '—' })}</div>
            <div>{t('pkg.willSave.rules')}</div>
          </div>
        </div>
      </div>
      </fieldset>
      {children}
    </div>
  );
}
