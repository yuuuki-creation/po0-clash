// Base components follow Clash Verge Rev (GPL-3.0): src/components/base and home/enhanced-card.tsx.
import { InboxRounded } from '@mui/icons-material';
import {
  alpha,
  Box,
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  Switch as MuiSwitch,
  type SwitchProps,
  type SxProps,
  type Theme,
  Typography,
} from '@mui/material';
import { styled } from '@mui/material/styles';
import { type CSSProperties, type ReactNode, useContext, useId, useLayoutEffect, useRef } from 'react';
import { t } from '../lib/i18n.js';
import { DialogLifecycle } from './DialogPresence';
export { DialogPresence } from './DialogPresence';

interface PageProps {
  title?: ReactNode;
  header?: ReactNode;
  contentStyle?: CSSProperties;
  children?: ReactNode;
  /** The content fills the page and scrolls by itself (tables, virtual lists). */
  full?: boolean;
}

export function BasePage({ title, header, contentStyle, full, children }: PageProps) {
  return (
    <div className="base-page">
      <header data-tauri-drag-region>
        <Typography sx={{ fontSize: 20, lineHeight: '28px', fontWeight: 600, letterSpacing: '-0.01em', whiteSpace: 'nowrap' }} data-tauri-drag-region>
          {title}
        </Typography>
        {header}
      </header>
      <div className={full ? 'base-container no-padding' : 'base-container'}>
        <section>
          <div className="base-content" style={contentStyle}>
            {children}
          </div>
        </section>
      </div>
    </div>
  );
}

interface DialogProps {
  title: ReactNode;
  open: boolean;
  okBtn?: ReactNode;
  cancelBtn?: ReactNode;
  disableOk?: boolean;
  disableCancel?: boolean;
  disableFooter?: boolean;
  okDisabled?: boolean;
  contentSx?: SxProps<Theme>;
  children?: ReactNode;
  loading?: boolean;
  onOk?: () => void;
  onCancel?: () => void;
  onClose?: () => void;
}

export function BaseDialog(props: DialogProps) {
  const { open, title, children, okBtn, cancelBtn, contentSx, disableCancel, disableOk, disableFooter, okDisabled } = props;
  const close = props.onClose ?? props.onCancel;
  const lifecycle = useContext(DialogLifecycle);
  const visible = open && (lifecycle?.open ?? true);
  const titleId = useId();
  const retained = useRef({ title, children });
  useLayoutEffect(() => {
    if (visible) retained.current = { title, children };
  }, [visible, title, children]);
  return (
    <Dialog open={visible} onClose={close} aria-labelledby={titleId} slotProps={{ transition: { onExited: lifecycle?.onExited } }}>
      <DialogTitle id={titleId}>{visible ? title : retained.current.title}</DialogTitle>
      <DialogContent sx={[{ maxWidth: '100%', boxSizing: 'border-box' }, ...(Array.isArray(contentSx) ? contentSx : [contentSx ?? {}])]}>
        <DialogLifecycle.Provider value={null}>{visible ? children : retained.current.children}</DialogLifecycle.Provider>
      </DialogContent>
      {!disableFooter && (
        <DialogActions>
          {!disableCancel && (
            <Button variant="outlined" onClick={props.onCancel ?? close}>
              {cancelBtn ?? t('common.cancel')}
            </Button>
          )}
          {!disableOk && (
            <Button loading={props.loading} disabled={okDisabled} variant="contained" onClick={props.onOk}>
              {okBtn ?? t('common.ok')}
            </Button>
          )}
        </DialogActions>
      )}
    </Dialog>
  );
}

export const Switch = styled((props: SwitchProps) => <MuiSwitch disableRipple {...props} />)(({ theme }) => ({
  width: 38,
  height: 22,
  padding: 0,
  marginRight: 1,
  '& .MuiSwitch-switchBase': {
    padding: 0,
    margin: 2,
    transitionDuration: '200ms',
    '&.Mui-checked': {
      transform: 'translateX(16px)',
      color: '#fff',
      '& + .MuiSwitch-track': { backgroundColor: theme.palette.primary.main, opacity: 1, border: 0 },
      '&.Mui-disabled + .MuiSwitch-track': { opacity: 0.45 },
    },
    '&.Mui-disabled .MuiSwitch-thumb': {
      color: theme.palette.mode === 'light' ? theme.palette.grey[100] : theme.palette.grey[600],
    },
    '&.Mui-disabled + .MuiSwitch-track': { opacity: theme.palette.mode === 'light' ? 0.6 : 0.3 },
  },
  '& .MuiSwitch-thumb': {
    boxSizing: 'border-box',
    width: 18,
    height: 18,
    boxShadow: '0 1px 2px rgba(0, 0, 0, 0.2)',
  },
  '& .MuiSwitch-track': {
    borderRadius: 11,
    backgroundColor: theme.palette.mode === 'light' ? 'rgba(120, 120, 128, 0.28)' : 'rgba(120, 120, 128, 0.42)',
    opacity: 1,
    transition: theme.transitions.create(['background-color'], { duration: 200 }),
  },
}));

interface CardProps {
  title: ReactNode;
  icon?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
  iconColor?: 'primary' | 'secondary' | 'error' | 'warning' | 'info' | 'success';
  minHeight?: number | string;
  noContentPadding?: boolean;
}

export function EnhancedCard({ title, action, children, minHeight, noContentPadding }: CardProps) {
  return (
    <Box
      sx={{
        height: '100%',
        display: 'flex',
        flexDirection: 'column',
        borderRadius: 2,
        bgcolor: 'surface.card',
        border: 1,
        borderColor: 'divider',
      }}
    >
      <Box
        sx={{
          px: 2,
          py: 1.25,
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          borderBottom: 1,
          borderColor: 'divider',
        }}
      >
        <Typography noWrap sx={{ fontWeight: 600, fontSize: 14, lineHeight: '20px', color: 'text.primary', minWidth: 0 }}>
          {title}
        </Typography>
        {action && <Box sx={{ ml: 2, flexShrink: 0 }}>{action}</Box>}
      </Box>
      <Box sx={{ flex: 1, display: 'flex', flexDirection: 'column', p: noContentPadding ? 0 : 2, minHeight }}>
        {children}
      </Box>
    </Box>
  );
}

export function BaseEmpty({ text, extra }: { text?: ReactNode; extra?: ReactNode }) {
  return (
    <Box
      sx={({ palette }) => ({
        width: '100%',
        height: '100%',
        minHeight: 240,
        display: 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        justifyContent: 'center',
        color: alpha(palette.text.secondary, 0.75),
      })}
    >
      <InboxRounded sx={{ fontSize: '4em' }} />
      <Typography sx={{ fontSize: '1.25em' }}>{text ?? t('common.empty')}</Typography>
      {extra}
    </Box>
  );
}
