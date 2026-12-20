// The window layout follows Clash Verge Rev (GPL-3.0): src/pages/_layout.tsx and src/components/layout.
import {
  Close,
  CropSquare,
  DnsOutlined,
  FilterNone,
  ForkRightRounded,
  HomeOutlined,
  LanguageRounded,
  Minimize,
  SettingsOutlined,
  SubjectOutlined,
  VerifiedUserOutlined,
  WifiRounded,
} from '@mui/icons-material';
import {
  Alert,
  Box,
  Button,
  IconButton,
  List,
  ListItem,
  ListItemButton,
  ListItemIcon,
  ListItemText,
  Menu,
  MenuItem,
  Paper,
  Snackbar,
  Typography,
} from '@mui/material';
import { type ReactNode, useEffect, useState } from 'react';
import { useSnapshot } from 'valtio';
import { BaseDialog } from '../base';
import { invoke, os, win } from '../ipc';
import { formatBytes, t } from '../lib/i18n.js';
import { app, dismissNotice, type PageId } from '../state/core';
import { settings, updateSettings } from '../state/settings';
import { update } from '../state/update';

export const navItems: { id: PageId; icon: ReactNode }[] = [
  { id: 'home', icon: <HomeOutlined /> },
  { id: 'proxies', icon: <WifiRounded /> },
  { id: 'profiles', icon: <DnsOutlined /> },
  { id: 'whitelist', icon: <VerifiedUserOutlined /> },
  { id: 'connections', icon: <LanguageRounded /> },
  { id: 'rules', icon: <ForkRightRounded /> },
  { id: 'logs', icon: <SubjectOutlined /> },
  { id: 'settings', icon: <SettingsOutlined /> },
];

function Logo() {
  return (
    <svg viewBox="0 0 1024 1024" aria-hidden="true">
      <clipPath id="logo-bowl">
        <circle cx="529" cy="430" r="206" />
      </clipPath>
      <rect width="1024" height="1024" rx="230" fill="#899BA6" />
      <g transform="translate(512 512) scale(1.12) translate(-508 -512)">
        <rect x="282" y="224" width="150" height="576" rx="75" fill="#F0EAE0" />
        <circle cx="529" cy="430" r="206" fill="#D6B2A8" />
        <rect x="282" y="224" width="150" height="576" rx="75" fill="#BE968E" clipPath="url(#logo-bowl)" />
      </g>
    </svg>
  );
}

function NavItem({ id, icon, selected }: { id: PageId; icon: ReactNode; selected: boolean }) {
  const label = t(`nav.${id}`);
  const isMac = os === 'macos';
  return (
    <ListItem disablePadding sx={{ py: '1px' }}>
      <ListItemButton
        aria-current={selected ? 'page' : undefined}
        selected={selected}
        title={label}
        onClick={() => (app.page = id)}
        sx={[
          {
            position: 'relative',
            borderRadius: isMac ? '8px' : '4px',
            px: isMac ? 1.25 : 1.5,
            py: isMac ? 0.6 : 0.85,
            minHeight: isMac ? 32 : 36,
            gap: 1.25,
            cursor: 'pointer',
            '& .MuiListItemIcon-root': {
              minWidth: 20,
              color: selected && isMac ? 'primary.main' : 'text.secondary',
              '& svg': { fontSize: 18 },
            },
            '& .MuiListItemText-primary': {
              fontSize: isMac ? 13 : 14,
              lineHeight: isMac ? '19px' : '20px',
              fontWeight: selected ? 600 : 400,
              color: 'text.primary',
            },
          },
          ({ palette: { mode, primary } }) => {
            const bgcolor = mode === 'light' ? 'rgba(0, 0, 0, 0.055)' : 'rgba(255, 255, 255, 0.08)';
            return {
              '&.Mui-selected': {
                bgcolor,
                '&::before': isMac
                  ? undefined
                  : {
                      content: '""',
                      position: 'absolute',
                      left: 0,
                      top: '50%',
                      transform: 'translateY(-50%)',
                      width: 3,
                      height: 16,
                      borderRadius: 2,
                      bgcolor: primary.main,
                    },
              },
              '&.Mui-selected:hover': { bgcolor },
            };
          },
        ]}
      >
        <ListItemIcon>{icon}</ListItemIcon>
        <ListItemText primary={label} />
      </ListItemButton>
    </ListItem>
  );
}

function SidebarTelemetry() {
  const { traffic, status } = useSnapshot(app);
  const up = formatBytes(traffic.up);
  const down = formatBytes(traffic.down);
  const nodeName = status?.currentNode || 'po0-clash';
  return (
    <Box sx={{ px: 1.5, py: 1, display: 'flex', flexDirection: 'column', gap: 0.25 }}>
      <Typography noWrap sx={{ fontSize: 11, lineHeight: '17px', fontWeight: 500, color: 'text.secondary' }}>
        {nodeName}
      </Typography>
      <Typography noWrap sx={{ fontSize: 11, lineHeight: '17px', color: 'text.secondary', opacity: 0.8 }}>
        {`↑ ${up}/s  ↓ ${down}/s`}
      </Typography>
    </Box>
  );
}

function WindowControls() {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    const sync = () => win.isMaximized().then(setMaximized);
    sync();
    const unlisten = win.onResized(sync);
    return () => void unlisten.then((stop) => stop());
  }, []);
  return (
    <Box sx={{ display: 'flex', gap: 1, alignItems: 'center', '> button': { cursor: 'default' } }}>
      <IconButton size="small" sx={{ fontSize: 16 }} title={t('window.minimize')} onClick={() => win.minimize()}>
        <Minimize fontSize="inherit" />
      </IconButton>
      <IconButton
        size="small"
        sx={{ fontSize: 16 }}
        title={maximized ? t('window.restore') : t('window.maximize')}
        onClick={() => win.toggleMaximize()}
      >
        {maximized ? <FilterNone fontSize="inherit" /> : <CropSquare fontSize="inherit" />}
      </IconButton>
      <IconButton
        size="small"
        sx={{ fontSize: 16, '&:hover': { bgcolor: 'error.main', color: '#fff' } }}
        title={t('window.close')}
        onClick={() => win.close()}
      >
        <Close fontSize="inherit" />
      </IconButton>
    </Box>
  );
}

function Notices() {
  const { notices } = useSnapshot(app);
  const current = notices[0];
  const [notice, setNotice] = useState(current);
  useEffect(() => { if (current) setNotice(current); }, [current]);
  return (
    <Snackbar
      key={notice?.id}
      open={!!current}
      anchorOrigin={{ vertical: 'top', horizontal: 'right' }}
      autoHideDuration={notice?.kind === 'error' ? 8000 : 4000}
      onClose={(_, reason) => reason !== 'clickaway' && notice && dismissNotice(notice.id)}
      sx={{ mt: 4, maxWidth: 420 }}
    >
      {notice && (
        <Alert
          severity={notice.kind}
          variant="filled"
          onClose={() => dismissNotice(notice.id)}
          sx={{ alignItems: 'center', boxShadow: '0 4px 20px rgba(0, 0, 0, 0.25)' }}
        >
          <span className="selectable">{notice.title}</span>
          {notice.detail && (
            <Typography className="selectable" sx={{ fontSize: 13, opacity: 0.9, whiteSpace: 'pre-wrap' }}>
              {notice.detail}
            </Typography>
          )}
        </Alert>
      )}
    </Snackbar>
  );
}

function UpdateDialog() {
  const { release, open, automatic } = useSnapshot(update);
  const close = () => (update.open = false);
  if (!release) return null;
  const notes = release.notes.trim();
  return (
    <BaseDialog
      open={open}
      title={t('update.title', { version: release.version })}
      okBtn={t('update.download')}
      cancelBtn={t('update.later')}
      onOk={() => {
        invoke('open_url', { url: release.url });
        close();
      }}
      onCancel={close}
      contentSx={{ width: 420, maxHeight: 360 }}
    >
      {notes && (
        <Typography className="selectable" sx={{ fontSize: 14, whiteSpace: 'pre-wrap', wordBreak: 'break-word' }}>
          {notes}
        </Typography>
      )}
      {automatic && (
        <Button
          size="small"
          color="inherit"
          sx={{ mt: 1, ml: -0.5, color: 'text.secondary' }}
          onClick={() => {
            updateSettings({ autoCheckUpdate: false });
            close();
          }}
        >
          {t('update.stop')}
        </Button>
      )}
    </BaseDialog>
  );
}

function Sidebar({ collapsed }: { collapsed: boolean }) {
  const { page } = useSnapshot(app);
  const { release } = useSnapshot(update);
  const [menu, setMenu] = useState<{ top: number; left: number } | null>(null);
  const primaryItems = navItems.filter((item) => item.id !== 'settings');
  const settingsItem = navItems.find((item) => item.id === 'settings')!;
  return (
    <div className="layout-content__left">
      <div
        className="the-menu"
        style={{ display: 'flex', flexDirection: 'column', flex: 1, minHeight: 0 }}
        onContextMenu={(event) => {
          event.preventDefault();
          setMenu({ top: event.clientY, left: event.clientX });
        }}
      >
        <List disablePadding sx={{ flex: 1, overflowY: 'auto' }}>
          {primaryItems.map((item) => (
            <NavItem key={item.id} id={item.id} icon={item.icon} selected={page === item.id} />
          ))}
        </List>
        {release && !collapsed && (
          <Box sx={{ px: 1, pb: 0.5 }}>
            <Button fullWidth size="small" variant="outlined" onClick={() => (update.open = true)}>
              {t('update.download')}
            </Button>
          </Box>
        )}
        {!collapsed && <SidebarTelemetry />}
        <List disablePadding>
          <NavItem id={settingsItem.id} icon={settingsItem.icon} selected={page === 'settings'} />
        </List>
      </div>
      <Menu
        open={!!menu}
        onClose={() => setMenu(null)}
        anchorReference="anchorPosition"
        anchorPosition={menu ?? undefined}
        slotProps={{ list: { sx: { py: 0.5 } } }}
      >
        <MenuItem
          dense
          onClick={() => {
            setMenu(null);
            updateSettings({ showNavLabels: collapsed });
          }}
        >
          {collapsed ? t('layout.expandNav') : t('layout.collapseNav')}
        </MenuItem>
      </Menu>
    </div>
  );
}

export function Layout({ children }: { children: ReactNode }) {
  const { page } = useSnapshot(app);
  const s = useSnapshot(settings).value;
  const collapsed = s?.showNavLabels === false;
  return (
    <>
      <Notices />
      <UpdateDialog />
      <Paper square elevation={0} className={`${os} layout${collapsed ? ' layout--nav-collapsed' : ''}`}>
        <div className="the_titlebar">
          <div className="the_titlebar-drag-region" data-tauri-drag-region>
            {os !== 'macos' && (
              <>
                <Box sx={{ width: 16, height: 16, display: 'flex' }}>
                  <Logo />
                </Box>
                <Typography sx={{ fontSize: 12, lineHeight: '18px', color: 'text.primary', fontWeight: 500 }}>
                  po0-clash
                </Typography>
              </>
            )}
          </div>
          {os !== 'macos' && <WindowControls />}
        </div>
        <div className="layout-content">
          <Sidebar collapsed={collapsed} />
          <div className="layout-content__right">
            <div className="the-content" data-page={page}>{children}</div>
          </div>
        </div>
      </Paper>
    </>
  );
}
