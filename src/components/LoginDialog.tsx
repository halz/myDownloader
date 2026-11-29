import { useState } from 'react';
import { Dialog, Field, Icon, Spinner } from './common';
import { invoke } from '../lib/ipc';
import { useT } from '../lib/i18n';
import { useApp } from '../lib/store';
import { useUi } from '../lib/ui';

export function LoginDialog() {
  const t = useT();
  const { message, email: prefill } = useUi((s) => s.login);
  const close = useUi((s) => s.closeLogin);
  const setAccount = useApp((s) => s.setAccount);
  const known = useApp((s) => s.account);
  const [email, setEmail] = useState(prefill ?? known?.email ?? '');
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [remember, setRemember] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const a = await invoke('login', { email: email.trim(), password, code: code.trim() || null, remember });
      setAccount(a);
      close();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  const emailGiven = !!(prefill ?? known?.email);
  return (
    <Dialog
      title={t('login.title')}
      width={440}
      onClose={close}
      onSubmit={() => void submit()}
      footer={
        <>
          <button type="button" className="btn" onClick={close}>
            {t('common.cancel')}
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy || !email.trim() || !password}>
            {busy && <Spinner />}
            {t('login.submit')}
          </button>
        </>
      }
    >
      {message && (
        <div role="alert" className="selectable mb-3 flex items-start gap-2 rounded-md bg-warn-bg px-3 py-2 text-warn">
          <Icon name="alert" className="mt-0.5" />
          <span className="min-w-0 break-words">{message}</span>
        </div>
      )}
      <Field label={t('login.email')} htmlFor="login-email">
        <input
          id="login-email"
          type="email"
          className="input selectable w-full"
          value={email}
          onChange={(e) => setEmail(e.target.value)}
          autoComplete="username"
          spellCheck={false}
          data-autofocus={emailGiven ? undefined : true}
        />
      </Field>
      <Field label={t('login.password')} htmlFor="login-pw">
        <input
          id="login-pw"
          type="password"
          className="input selectable w-full"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          autoComplete="current-password"
          data-autofocus={emailGiven ? true : undefined}
        />
      </Field>
      <Field label={t('login.code')} htmlFor="login-code" hint={t('login.codeHint')}>
        <input
          id="login-code"
          className="input selectable w-40 tnum"
          value={code}
          onChange={(e) => setCode(e.target.value.replace(/\s/g, ''))}
          inputMode="numeric"
          autoComplete="one-time-code"
          maxLength={8}
        />
      </Field>
      <div className="grid grid-cols-[128px_minmax(0,1fr)] gap-x-3">
        <span />
        <label className="flex items-center gap-2">
          <input type="checkbox" checked={remember} onChange={(e) => setRemember(e.target.checked)} />
          {t('login.remember')}
        </label>
      </div>
      {error && (
        <div role="alert" className="selectable mt-3 flex items-start gap-2 rounded-md bg-err-bg px-3 py-2 text-err">
          <Icon name="alert" className="mt-0.5" />
          <span className="min-w-0 break-words">{error}</span>
        </div>
      )}
    </Dialog>
  );
}
