import { useCallback, useEffect, useRef, useState } from 'react';
import { ConfirmDialog, Icon, Spinner } from './common';
import { PairingDialog } from './PairingDialog';
import { Group, Row, WideRow } from './SettingsParts';
import { HostBadges } from './TargetSwitcher';
import { pairWithHost, refreshHosts, switchTarget } from '../lib/actions';
import { formatDate } from '../lib/format';
import { useT } from '../lib/i18n';
import { invoke, listen, errorMessage } from '../lib/ipc';
import { copyText } from '../lib/platform';
import { isAndroid, useIsRemote, useRemote } from '../lib/remote';
import { DEVICE_NAME_MAX, addressWithPort, countdown, deviceNameValid, pairingBlockedReason, parsePort, validatePorts } from '../lib/remoteLogic';
import { useUi } from '../lib/ui';
import type { DeviceRole, ExtensionClient, PairedDevice, RemoteConfig } from '../lib/types';

function CopyButton({ text, label, disabled }: { text: string; label?: string; disabled?: boolean }) {
  const t = useT();
  const [done, setDone] = useState(false);
  return (
    <button
      type="button"
      className="btn btn-sm shrink-0"
      disabled={disabled}
      onClick={() =>
        void copyText(text).then(() => {
          setDone(true);
          setTimeout(() => setDone(false), 1800);
        })
      }
    >
      <Icon name={done ? 'check' : 'copy'} size={12} />
      {done ? t('remote.copied') : (label ?? t('remote.copy'))}
    </button>
  );
}

function Switch({ checked, onChange, label, hint, disabled, id }: { checked: boolean; onChange: (v: boolean) => void; label: string; hint?: string; disabled?: boolean; id: string }) {
  return (
    <div className="border-b border-line/60 py-2 last:border-b-0">
      <label className="flex items-start gap-3">
        <input id={id} className="mt-[2px]" type="checkbox" role="switch" checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
        <span>
          {label}
          {hint && <span className="block text-[12px] text-muted">{hint}</span>}
        </span>
      </label>
    </div>
  );
}

function useTimeLabel() {
  const t = useT();
  return (ts: number | null) => (ts ? formatDate(ts) : t('remote.never'));
}

// ------------------------------------------------------------ this device

function StatusLine() {
  const t = useT();
  const status = useRemote((s) => s.status);
  if (!status) return <span className="text-muted">…</span>;
  switch (status.state) {
    case 'off':
      return <span className="badge bg-surface2 text-muted">{t('remote.status.off')}</span>;
    case 'listening':
      return (
        <div data-testid="remote-status" data-state="listening">
          {status.addresses.length === 0 ? (
            <span className="badge bg-ok-bg text-ok">
              <Icon name="check" size={11} />
              {t('remote.status.on')}
            </span>
          ) : (
            <>
              <span className="badge bg-ok-bg text-ok">
                <Icon name="check" size={11} />
                {t('remote.status.listening')}
              </span>
              <ul className="m-0 mt-1.5 list-none space-y-1 p-0">
                {status.addresses.map((a) => (
                  <li key={a} className="flex items-center gap-2">
                    <span className="selectable font-mono text-[12px]">{addressWithPort(a, status.port)}</span>
                    <CopyButton text={addressWithPort(a, status.port)} />
                  </li>
                ))}
              </ul>
            </>
          )}
        </div>
      );
    case 'no_tailnet':
      return (
        <div data-testid="remote-status" data-state="no_tailnet" className="text-warn">
          <span className="badge bg-warn-bg text-warn">
            <Icon name="alert" size={11} />
            {t('remote.status.noTailnet')}
          </span>
          <div className="mt-1 text-[12px] text-muted">{t('remote.status.noTailnetHint')}</div>
        </div>
      );
    case 'error':
      return (
        <div data-testid="remote-status" data-state="error">
          <span className="badge bg-err-bg text-err">
            <Icon name="alert" size={11} />
            {t('remote.status.error')}
          </span>
          <div className="selectable mt-1 break-words text-[12px] text-err">{status.error}</div>
        </div>
      );
  }
}

function ThisDeviceGroup({ cfg, setCfg }: { cfg: RemoteConfig; setCfg: (c: RemoteConfig) => void }) {
  const t = useT();
  const toast = useUi((s) => s.toast);
  const android = isAndroid();
  const [name, setName] = useState(cfg.deviceName);
  const [listen, setListen] = useState(String(cfg.listenPort));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    setName(cfg.deviceName);
    setListen(String(cfg.listenPort));
  }, [cfg.deviceName, cfg.listenPort]);

  const listenPort = parsePort(listen);
  const ports = validatePorts(listenPort, cfg.extensionPort);
  const portProblem = android ? null : ports.listen;
  const nameOk = deviceNameValid(name);
  const dirty = name.trim() !== cfg.deviceName || (!android && listenPort !== cfg.listenPort);

  const apply = async (next: RemoteConfig) => {
    setBusy(true);
    setError(null);
    try {
      setCfg(await invoke('set_remote_config', { config: next }));
      return true;
    } catch (e) {
      setError(errorMessage(e));
      return false;
    } finally {
      setBusy(false);
    }
  };

  return (
    <Group title={t('remote.group')} id="remote">
      <p className="m-0 mb-2 text-[12px] text-muted">{t('remote.groupHint')}</p>
      <Switch
        id="remote-enabled"
        checked={cfg.enabled}
        disabled={busy}
        label={t('remote.enabled')}
        hint={android ? t('remote.enabledHintAndroid') : t('remote.enabledHint')}
        onChange={(enabled) => void apply({ ...cfg, enabled })}
      />
      <Row label={t('remote.status')}>
        <StatusLine />
      </Row>
      <Row label={t('remote.deviceName')} hint={t('remote.deviceNameHint', { n: DEVICE_NAME_MAX })} htmlFor="remote-name">
        <input id="remote-name" className="input w-full" value={name} maxLength={DEVICE_NAME_MAX} onChange={(e) => setName(e.target.value)} autoComplete="off" />
        {!nameOk && <div className="mt-0.5 text-[12px] text-err">{t('remote.deviceNameInvalid')}</div>}
      </Row>
      {!android && (
        <Row label={t('remote.listenPort')} hint={t('remote.listenPortHint')} htmlFor="remote-port">
          <input id="remote-port" className="input w-28 tnum" inputMode="numeric" value={listen} onChange={(e) => setListen(e.target.value)} aria-invalid={!!portProblem} />
          {portProblem && (
            <div role="alert" className="mt-0.5 text-[12px] text-err">
              {portProblem === 'same' ? t('remote.portSame') : t('remote.portRange')}
            </div>
          )}
        </Row>
      )}
      <Row label={t('remote.deviceId')} hint={t('remote.deviceIdHint')}>
        <div className="flex items-center gap-2">
          <span className="selectable min-w-0 flex-1 break-all font-mono text-[12px]" data-testid="device-id">
            {cfg.deviceId}
          </span>
          <CopyButton text={cfg.deviceId} />
        </div>
      </Row>
      <div className="flex items-center justify-end gap-2 pt-2">
        {error && (
          <span role="alert" className="selectable mr-auto min-w-0 break-words text-[12px] text-err">
            {error}
          </span>
        )}
        <button
          className="btn btn-primary"
          disabled={!dirty || busy || !nameOk || !!portProblem}
          onClick={() => void apply({ ...cfg, deviceName: name.trim(), listenPort: android || Number.isNaN(listenPort) ? cfg.listenPort : listenPort }).then((ok) => ok && toast('success', t('remote.applied')))}
          data-testid="remote-apply"
        >
          {busy ? <Spinner /> : <Icon name="check" size={14} />}
          {t('remote.apply')}
        </button>
      </div>
    </Group>
  );
}

// ------------------------------------------------- devices that may operate this PC

function DeviceRow({ d, onChanged, onRevoke }: { d: PairedDevice; onChanged: () => void; onRevoke: (d: PairedDevice) => void }) {
  const t = useT();
  const time = useTimeLabel();
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(d.name);
  const [err, setErr] = useState<string | null>(null);
  const save = async (patch: { name?: string; role?: DeviceRole }) => {
    setErr(null);
    try {
      await invoke('update_device', { id: d.id, name: (patch.name ?? d.name).trim(), role: patch.role ?? d.role });
      setEditing(false);
      onChanged();
    } catch (e) {
      setErr(errorMessage(e));
    }
  };
  return (
    <li className="border-b border-line/60 py-2 last:border-b-0" data-testid="device-row">
      <div className="flex flex-wrap items-center gap-2">
        <Icon name={d.kind === 'android' ? 'user' : 'home'} size={14} className="text-muted" />
        {editing ? (
          <form
            className="flex min-w-0 flex-1 gap-1.5"
            onSubmit={(e) => {
              e.preventDefault();
              if (deviceNameValid(name)) void save({ name });
            }}
          >
            <input className="input min-w-0 flex-1" value={name} maxLength={DEVICE_NAME_MAX} autoFocus onChange={(e) => setName(e.target.value)} aria-label={t('remote.deviceName')} />
            <button className="btn btn-sm btn-primary" type="submit" disabled={!deviceNameValid(name)}>
              {t('remote.save')}
            </button>
            <button className="btn btn-sm" type="button" onClick={() => (setEditing(false), setName(d.name))}>
              {t('common.cancel')}
            </button>
          </form>
        ) : (
          <>
            <span className="min-w-0 flex-1 truncate font-medium" data-testid="device-name">
              {d.name}
            </span>
            {d.connected && <span className="badge bg-ok-bg text-ok">{t('remote.connected')}</span>}
            <button className="btn btn-sm btn-ghost" onClick={() => setEditing(true)} aria-label={t('remote.rename', { name: d.name })} title={t('remote.renameShort')}>
              <Icon name="edit" size={12} />
            </button>
          </>
        )}
      </div>
      <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 pl-6 text-[12px] text-muted">
        <span>{t('remote.pairedAt', { date: formatDate(d.pairedAt) })}</span>
        <span>{t('remote.lastSeen', { date: time(d.lastSeenAt) })}</span>
        <label className="ml-auto flex items-center gap-1.5">
          {t('remote.role')}
          <select className="input !h-7 !py-0" value={d.role} aria-label={t('remote.roleOf', { name: d.name })} onChange={(e) => void save({ role: e.target.value as DeviceRole })}>
            <option value="full">{t('remote.role.full')}</option>
            <option value="addOnly">{t('remote.role.addOnly')}</option>
          </select>
        </label>
        <button className="btn btn-sm btn-danger" onClick={() => onRevoke(d)} aria-label={t('remote.revokeOf', { name: d.name })}>
          <Icon name="trash" size={12} />
          {t('remote.revoke')}
        </button>
      </div>
      {err && (
        <div role="alert" className="selectable mt-1 pl-6 text-[12px] text-err">
          {err}
        </div>
      )}
    </li>
  );
}

function DevicesGroup({ cfg }: { cfg: RemoteConfig }) {
  const t = useT();
  const status = useRemote((s) => s.status);
  const toast = useUi((s) => s.toast);
  const [devices, setDevices] = useState<PairedDevice[] | null>(null);
  const [role, setRole] = useState<DeviceRole>('full');
  const [pairing, setPairing] = useState(false);
  const [revoking, setRevoking] = useState<PairedDevice | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      setDevices(await invoke('list_devices'));
    } catch (e) {
      setError(errorMessage(e));
    }
  }, []);
  useEffect(() => {
    void load();
    let off: (() => void) | undefined;
    let gone = false;
    void listen('remote:devices', () => void load()).then((f) => (gone ? f() : (off = f)));
    return () => {
      gone = true;
      off?.();
    };
  }, [load]);

  const blocked = pairingBlockedReason(cfg.enabled, status);
  const why = blocked === 'off' ? t('remote.pair.blockedOff') : blocked === 'no_tailnet' ? t('remote.pair.blockedTailnet') : blocked === 'error' ? t('remote.pair.blockedError') : blocked === 'unknown' ? t('common.loading') : null;

  return (
    <Group title={t('remote.devices.group')} id="remote-devices">
      <p className="m-0 mb-2 text-[12px] text-muted">{t('remote.devices.hint')}</p>
      {error && (
        <div role="alert" className="selectable mb-2 text-err">
          {error}
        </div>
      )}
      {devices === null ? (
        <div className="py-2 text-muted">{t('common.loading')}</div>
      ) : devices.length === 0 ? (
        <div className="py-2 text-muted" data-testid="devices-empty">
          {t('remote.devices.empty')}
        </div>
      ) : (
        <ul className="m-0 list-none p-0" aria-label={t('remote.devices.group')}>
          {devices.map((d) => (
            <DeviceRow key={d.id} d={d} onChanged={() => void load()} onRevoke={setRevoking} />
          ))}
        </ul>
      )}
      <div className="mt-2 border-t border-line pt-3">
        <div className="flex flex-wrap items-center gap-2">
          <label className="flex items-center gap-2">
            {t('remote.role')}
            <select className="input !h-8" value={role} onChange={(e) => setRole(e.target.value as DeviceRole)} aria-label={t('remote.pair.roleLabel')} data-testid="pair-role">
              <option value="full">{t('remote.role.full')}</option>
              <option value="addOnly">{t('remote.role.addOnly')}</option>
            </select>
          </label>
          <button className="btn btn-primary" disabled={blocked !== null} onClick={() => setPairing(true)} data-testid="add-device">
            <Icon name="plus" size={14} />
            {t('remote.pair.start')}
          </button>
        </div>
        <div className="mt-1 text-[12px] text-muted">{why ?? (role === 'full' ? t('remote.role.fullHint') : t('remote.role.addOnlyHint'))}</div>
      </div>
      {pairing && <PairingDialog role={role} knownIds={(devices ?? []).map((d) => d.id)} onClose={() => setPairing(false)} />}
      {revoking && (
        <ConfirmDialog
          title={t('remote.revoke.title', { name: revoking.name })}
          message={t('remote.revoke.body', { name: revoking.name })}
          confirmLabel={t('remote.revoke')}
          danger
          onClose={() => setRevoking(null)}
          onConfirm={() => {
            const d = revoking;
            setRevoking(null);
            invoke('revoke_device', { id: d.id })
              .then(() => load())
              .then(() => toast('success', t('remote.revoke.done', { name: d.name })))
              .catch((e) => toast('error', errorMessage(e)));
          }}
        />
      )}
    </Group>
  );
}

// ------------------------------------------------------ PCs this device operates

function HostsGroup({ cfg }: { cfg: RemoteConfig }) {
  const t = useT();
  const toast = useUi((s) => s.toast);
  const hosts = useRemote((s) => s.hosts);
  const [forgetting, setForgetting] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [name, setName] = useState(cfg.deviceName);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const time = useTimeLabel();
  const forget = hosts?.find((h) => h.id === forgetting) ?? null;

  const add = async () => {
    setBusy(true);
    setError(null);
    const err = await pairWithHost(code, name);
    setBusy(false);
    if (err) setError(err);
    else setCode(''); // the code is a secret: do not keep it
  };

  return (
    <Group title={t('remote.hosts.group')} id="remote-hosts">
      <p className="m-0 mb-2 text-[12px] text-muted">{t('remote.hosts.hint')}</p>
      {(hosts ?? []).length === 0 ? (
        <div className="py-2 text-muted" data-testid="hosts-empty">
          {t('remote.hosts.empty')}
        </div>
      ) : (
        <ul className="m-0 list-none p-0" aria-label={t('remote.hosts.group')}>
          {(hosts ?? []).map((h) => (
            <li key={h.id} className="flex flex-wrap items-center gap-2 border-b border-line/60 py-2 last:border-b-0" data-testid="host-row">
              <Icon name="cloud" size={14} className="text-muted" />
              <span className="min-w-0 flex-1 truncate font-medium max-[500px]:basis-full">{h.name}</span>
              {h.online ? <span className="badge bg-ok-bg text-ok">{t('remote.online')}</span> : null}
              <HostBadges host={{ ...h, online: true }} />
              {!h.online && <span className="badge bg-warn-bg text-warn">{t('remote.offline')}</span>}
              <span className="text-[12px] text-muted">{h.role === 'full' ? t('remote.role.full') : t('remote.role.addOnly')}</span>
              {!h.online && <span className="text-[12px] text-muted">{t('remote.lastSeen', { date: time(h.lastSeenAt) })}</span>}
              <button className="btn btn-sm" onClick={() => void switchTarget(h.id)}>
                {t('remote.operate')}
              </button>
              <button className="btn btn-sm btn-danger" onClick={() => setForgetting(h.id)} aria-label={t('remote.forgetOf', { name: h.name })}>
                <Icon name="trash" size={12} />
                {t('remote.forget')}
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="mt-2 border-t border-line pt-3">
        <h4 className="m-0 mb-1 text-[13px] font-semibold">{t('remote.addPc')}</h4>
        <p className="m-0 mb-2 text-[12px] text-muted">{t('remote.addPcHint')}</p>
        <WideRow label={t('remote.pair.codeLabel')} htmlFor="host-code">
          <textarea id="host-code" className="input selectable w-full font-mono text-[12px]" rows={3} value={code} onChange={(e) => setCode(e.target.value)} placeholder="mydl1:…" autoComplete="off" spellCheck={false} />
        </WideRow>
        <WideRow label={t('remote.pair.nameLabel')} htmlFor="host-devname">
          <input id="host-devname" className="input w-full" value={name} onChange={(e) => setName(e.target.value)} maxLength={DEVICE_NAME_MAX} autoComplete="off" />
        </WideRow>
        {error && (
          <div role="alert" className="selectable mb-2 rounded-md bg-err-bg px-3 py-2 text-err">
            {error}
          </div>
        )}
        <div className="flex justify-end">
          <button className="btn btn-primary" disabled={busy || !code.trim() || !deviceNameValid(name)} onClick={() => void add()} data-testid="host-add">
            {busy ? <Spinner /> : <Icon name="plus" size={14} />}
            {t('remote.addPc')}
          </button>
        </div>
      </div>
      {forget && (
        <ConfirmDialog
          title={t('remote.forget.title', { name: forget.name })}
          message={t('remote.forget.body', { name: forget.name })}
          confirmLabel={t('remote.forget')}
          danger
          onClose={() => setForgetting(null)}
          onConfirm={() => {
            const h = forget;
            setForgetting(null);
            invoke('forget_host', { hostId: h.id })
              .then(() => refreshHosts())
              .then(() => toast('success', t('remote.forget.done', { name: h.name })))
              .catch((e) => toast('error', errorMessage(e)));
          }}
        />
      )}
    </Group>
  );
}

// ------------------------------------------------------------ browser extension

function ExtensionGroup({ cfg, setCfg }: { cfg: RemoteConfig; setCfg: (c: RemoteConfig) => void }) {
  const t = useT();
  const toast = useUi((s) => s.toast);
  const time = useTimeLabel();
  const [port, setPort] = useState(String(cfg.extensionPort));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [clients, setClients] = useState<ExtensionClient[]>([]);
  const [code, setCode] = useState<{ code: string; expiresAt: number } | null>(null);
  const [now, setNow] = useState(Date.now());
  const [revoking, setRevoking] = useState<ExtensionClient | null>(null);
  const known = useRef<Set<string>>(new Set());

  useEffect(() => setPort(String(cfg.extensionPort)), [cfg.extensionPort]);
  const extPort = parsePort(port);
  const ports = validatePorts(cfg.listenPort, extPort);
  const portProblem = ports.extension;

  const load = useCallback(async () => {
    if (!cfg.extensionEnabled) return setClients([]);
    try {
      setClients(await invoke('list_extensions'));
    } catch {
      /* shown on the next action */
    }
  }, [cfg.extensionEnabled]);
  useEffect(() => void load(), [load]);

  // while a code is shown: tick the countdown and watch for the extension appearing
  useEffect(() => {
    if (!code) return;
    const tick = setInterval(() => setNow(Date.now()), 1000);
    const poll = setInterval(() => {
      invoke('list_extensions')
        .then((list) => {
          setClients(list);
          const fresh = list.find((c) => !known.current.has(c.id));
          if (fresh) {
            toast('success', t('remote.ext.connected', { name: fresh.name }));
            setCode(null); // one success ends the code
          }
        })
        .catch(() => {});
    }, 2000);
    return () => {
      clearInterval(tick);
      clearInterval(poll);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [code]);
  // the code is a secret: it is dropped when it expires and when this group goes away
  const cd = code ? countdown(code.expiresAt, now) : null;
  useEffect(() => {
    if (cd?.expired) setCode(null);
  }, [cd?.expired]);
  useEffect(() => () => setCode(null), []);

  const apply = async (next: RemoteConfig) => {
    setBusy(true);
    setError(null);
    try {
      setCfg(await invoke('set_remote_config', { config: next }));
      return true;
    } catch (e) {
      setError(errorMessage(e));
      return false;
    } finally {
      setBusy(false);
    }
  };

  const startPairing = async () => {
    setError(null);
    try {
      known.current = new Set(clients.map((c) => c.id));
      const r = await invoke('start_extension_pairing');
      setNow(Date.now());
      setCode(r);
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  return (
    <Group title={t('remote.ext.group')} id="remote-ext">
      <p className="m-0 mb-2 text-[12px] text-muted">{t('remote.ext.hint')}</p>
      <Switch id="ext-enabled" checked={cfg.extensionEnabled} disabled={busy} label={t('remote.ext.enabled')} hint={t('remote.ext.enabledHint')} onChange={(extensionEnabled) => void apply({ ...cfg, extensionEnabled })} />
      <Row label={t('remote.ext.port')} hint={t('remote.ext.portHint')} htmlFor="ext-port">
        <div className="flex items-center gap-2">
          <input id="ext-port" className="input w-28 tnum" inputMode="numeric" value={port} onChange={(e) => setPort(e.target.value)} aria-invalid={!!portProblem} />
          <button className="btn" disabled={busy || !!portProblem || extPort === cfg.extensionPort} onClick={() => void apply({ ...cfg, extensionPort: extPort })}>
            {t('remote.apply')}
          </button>
        </div>
        {portProblem && (
          <div role="alert" className="mt-0.5 text-[12px] text-err">
            {portProblem === 'same' ? t('remote.portSame') : t('remote.portRange')}
          </div>
        )}
      </Row>
      <Row label={t('remote.ext.pairing')} hint={cfg.extensionEnabled ? t('remote.ext.pairingHint') : t('remote.ext.pairingOff')}>
        <button className="btn" disabled={!cfg.extensionEnabled} onClick={() => void startPairing()} data-testid="ext-pair">
          <Icon name="plus" size={14} />
          {t('remote.ext.pair')}
        </button>
      </Row>
      {code && cd && (
        <div className="my-2 rounded-md border border-line bg-surface2 p-3" data-testid="ext-code-box">
          <div className="flex flex-wrap items-center gap-3">
            <span className="selectable font-mono text-[22px] font-semibold tracking-[0.2em]" data-testid="ext-code">
              {code.code}
            </span>
            <CopyButton text={code.code} />
            <span className="tnum" role="timer" data-testid="ext-countdown">
              {t('remote.pair.expiresIn', { time: cd.label })}
            </span>
            <button className="btn btn-sm ml-auto" onClick={() => setCode(null)}>
              {t('remote.pair.cancel')}
            </button>
          </div>
          <div className="mt-1 text-[12px] text-muted">{t('remote.ext.codeHint')}</div>
        </div>
      )}
      {error && (
        <div role="alert" className="selectable my-1 text-err">
          {error}
        </div>
      )}
      <div className="mt-1 border-t border-line pt-2">
        <h4 className="m-0 mb-1 text-[13px] font-semibold">{t('remote.ext.clients')}</h4>
        {clients.length === 0 ? (
          <div className="text-muted" data-testid="ext-empty">
            {t('remote.ext.none')}
          </div>
        ) : (
          <ul className="m-0 list-none p-0">
            {clients.map((c) => (
              <li key={c.id} className="flex flex-wrap items-center gap-2 border-b border-line/60 py-1.5 last:border-b-0" data-testid="ext-row">
                <span className="font-medium">{c.name}</span>
                <span className="selectable min-w-0 flex-1 truncate font-mono text-[11px] text-muted" title={c.origin}>
                  {c.origin}
                </span>
                <span className="text-[12px] text-muted">{t('remote.lastUsed', { date: time(c.lastUsedAt) })}</span>
                <button className="btn btn-sm btn-danger" onClick={() => setRevoking(c)} aria-label={t('remote.revokeOf', { name: c.name })}>
                  <Icon name="trash" size={12} />
                  {t('remote.revoke')}
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
      {revoking && (
        <ConfirmDialog
          title={t('remote.ext.revoke.title', { name: revoking.name })}
          message={t('remote.ext.revoke.body', { name: revoking.name })}
          confirmLabel={t('remote.revoke')}
          danger
          onClose={() => setRevoking(null)}
          onConfirm={() => {
            const c = revoking;
            setRevoking(null);
            invoke('revoke_extension', { id: c.id })
              .then(() => load())
              .then(() => toast('success', t('remote.revoke.done', { name: c.name })))
              .catch((e) => toast('error', errorMessage(e)));
          }}
        />
      )}
    </Group>
  );
}

// -------------------------------------------------------------------- all

/** The remote control groups of the settings screen. On another PC they are not available (remote setup stays on each PC). */
export function RemoteSettings() {
  const t = useT();
  const remote = useIsRemote();
  const android = isAndroid();
  const [cfg, setCfg] = useState<RemoteConfig | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (remote && !android) return;
    invoke('get_remote_config')
      .then(setCfg)
      .catch((e) => setError(errorMessage(e)));
  }, [remote, android]);

  if (remote && !android) {
    return (
      <Group title={t('remote.group')} id="remote">
        <div className="flex flex-wrap items-center gap-3 py-1" data-testid="remote-settings-denied">
          <span className="flex min-w-0 flex-1 items-start gap-2 text-muted">
            <Icon name="alert" size={14} className="mt-0.5" />
            {t('remote.settingsOnRemote')}
          </span>
          <button className="btn" onClick={() => void switchTarget(null)}>
            {t('remote.openThisPc')}
          </button>
        </div>
      </Group>
    );
  }
  if (!cfg)
    return (
      <Group title={t('remote.group')} id="remote">
        {error ? <div className="selectable text-err">{error}</div> : <div className="text-muted">{t('common.loading')}</div>}
      </Group>
    );
  return (
    <>
      <ThisDeviceGroup cfg={cfg} setCfg={setCfg} />
      {!android && <DevicesGroup cfg={cfg} />}
      <HostsGroup cfg={cfg} />
      {!android && <ExtensionGroup cfg={cfg} setCfg={setCfg} />}
    </>
  );
}
