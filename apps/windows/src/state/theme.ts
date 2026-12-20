import { useMediaQuery } from '@mui/material';
import { alpha, createTheme, type Shadows, type Theme } from '@mui/material/styles';
import { useEffect, useMemo, useState } from 'react';
import { useSnapshot } from 'valtio';
import { platform, win } from '../ipc';
import { settings } from './settings';

/** The core's built-in accent; it stands for "no choice made", which shows the default palette below. */
export const DEFAULT_ACCENT = 0xff0064e0;

export const presets: [string, string][] = [
  ['blue', '#007AFF'],
  ['indigo', '#5856D6'],
  ['purple', '#AF52DE'],
  ['pink', '#FF2D55'],
  ['orange', '#FF9500'],
  ['green', '#34C759'],
  ['pine', '#24694C'],
  ['teal', '#30B0C7'],
  ['graphite', '#8E8E93'],
];

export const toHex = (argb: number) => `#${(argb & 0xffffff).toString(16).padStart(6, '0').toUpperCase()}`;
export const toArgb = (hex: string) => (0xff000000 | parseInt(hex.slice(1), 16)) >>> 0;

const isMac = platform === 'macos';

const FONT = isMac
  ? '-apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Noto Sans SC", sans-serif'
  : '"Segoe UI Variable", "Segoe UI", "Microsoft YaHei UI", "Noto Sans SC", sans-serif';

const light = isMac
  ? {
      primary: '#007AFF',
      secondary: '#5856D6',
      text: '#1D1D1F',
      textSecondary: 'rgba(60, 60, 67, 0.65)',
      error: '#FF3B30',
      warning: '#FF9500',
      success: '#28A745',
      paper: '#FFFFFF',
      page: '#FFFFFF',
      card: 'rgba(0, 0, 0, 0.03)',
      sidebar: 'rgba(246, 246, 248, 0.88)',
      divider: 'rgba(0, 0, 0, 0.06)',
      scroller: 'rgba(0, 0, 0, 0.2)',
    }
  : {
      primary: '#005FB8',
      secondary: '#5856D6',
      text: '#1B1B1B',
      textSecondary: '#606060',
      error: '#C42B1C',
      warning: '#9D5D00',
      success: '#0F7B0F',
      paper: '#F3F3F3',
      page: '#F9F9F9',
      card: '#FFFFFF',
      sidebar: '#F3F3F3',
      divider: 'rgba(0, 0, 0, 0.07)',
      scroller: 'rgba(0, 0, 0, 0.22)',
    };

const dark = isMac
  ? {
      primary: '#0A84FF',
      secondary: '#5E5CE6',
      text: '#F5F5F7',
      textSecondary: 'rgba(235, 235, 245, 0.6)',
      error: '#FF453A',
      warning: '#FF9F0A',
      success: '#30D158',
      paper: '#1E1E20',
      page: '#1E1E20',
      card: 'rgba(255, 255, 255, 0.05)',
      sidebar: 'rgba(38, 38, 42, 0.86)',
      divider: 'rgba(255, 255, 255, 0.08)',
      scroller: 'rgba(255, 255, 255, 0.22)',
    }
  : {
      primary: '#60CDFF',
      secondary: '#A69BFF',
      text: '#FFFFFF',
      textSecondary: 'rgba(255, 255, 255, 0.72)',
      error: '#FF99A4',
      warning: '#FCE100',
      success: '#6CCB5F',
      paper: '#202020',
      page: '#272727',
      card: '#2D2D2D',
      sidebar: '#202020',
      divider: 'rgba(255, 255, 255, 0.08)',
      scroller: 'rgba(255, 255, 255, 0.24)',
    };

const black = { ...dark, paper: '#000000', page: '#000000', card: '#141414', sidebar: '#0C0C0C' };

declare module '@mui/material/styles' {
  interface Palette {
    surface: { page: string; card: string };
  }
  interface PaletteOptions {
    surface?: { page: string; card: string };
  }
}

function useSystemDark() {
  const [prefersDark, setPrefersDark] = useState(() => matchMedia('(prefers-color-scheme: dark)').matches);
  useEffect(() => {
    const query = matchMedia('(prefers-color-scheme: dark)');
    const onChange = (event: MediaQueryListEvent) => setPrefersDark(event.matches);
    query.addEventListener('change', onChange);
    return () => query.removeEventListener('change', onChange);
  }, []);
  return prefersDark;
}

export function useAppTheme(): Theme {
  const s = useSnapshot(settings).value;
  const systemDark = useSystemDark();
  const reducedMotion = useMediaQuery('(prefers-reduced-motion: reduce)');
  const isDark = s?.themeMode === 'dark' || (s?.themeMode !== 'light' && systemDark);
  const tone = isDark ? (s?.pureBlack ? black : dark) : light;
  const custom = s && s.themeColor !== DEFAULT_ACCENT ? toHex(s.themeColor) : null;
  const primary = custom ?? tone.primary;

  const theme = useMemo(
    () =>
      createTheme({
        breakpoints: { values: { xs: 0, sm: 650, md: 900, lg: 1200, xl: 1536 } },
        palette: {
          mode: isDark ? 'dark' : 'light',
          primary: { main: primary },
          secondary: { main: tone.secondary },
          info: { main: primary },
          error: { main: tone.error },
          warning: { main: tone.warning },
          success: { main: tone.success },
          text: { primary: tone.text, secondary: tone.textSecondary },
          background: { paper: tone.paper, default: tone.paper },
          divider: tone.divider,
          surface: { page: tone.page, card: tone.card },
        },
        shadows: Array(25).fill('none') as Shadows,
        typography: {
          fontFamily: FONT,
          fontSize: isMac ? 13 : 14,
          h6: { fontSize: isMac ? 15 : 20, lineHeight: isMac ? '21px' : '28px', fontWeight: 700 },
          subtitle1: { fontSize: isMac ? 13 : 16, lineHeight: isMac ? '19px' : '22px', fontWeight: 600 },
          body1: { fontSize: isMac ? 13 : 14, lineHeight: isMac ? '19px' : '20px' },
          body2: { fontSize: isMac ? 13 : 14, lineHeight: isMac ? '19px' : '20px' },
          caption: { fontSize: isMac ? 11 : 12, lineHeight: isMac ? '17px' : '18px' },
        },
        shape: { borderRadius: isMac ? 12 : 6 },
        components: {
          MuiButton: {
            defaultProps: { disableElevation: true },
            styleOverrides: {
              root: {
                textTransform: 'none',
                borderRadius: isMac ? 8 : 4,
                fontSize: isMac ? 13 : 14,
                lineHeight: isMac ? '19px' : '20px',
                minHeight: isMac ? 28 : 32,
              },
            },
          },
          MuiTab: { styleOverrides: { root: { textTransform: 'none' } } },
          MuiDialog: {
            defaultProps: { transitionDuration: reducedMotion ? 0 : undefined },
            styleOverrides: {
              paper: {
                backgroundColor: isDark ? '#242426' : '#FFFFFF',
                backgroundImage: 'none',
                borderRadius: isMac ? 18 : 8,
                border: `1px solid ${tone.divider}`,
                boxShadow: isMac ? '0 18px 42px rgba(0, 0, 0, 0.22)' : '0 16px 36px rgba(0, 0, 0, 0.2)',
              },
            },
          },
          MuiMenu: {
            defaultProps: { transitionDuration: reducedMotion ? 0 : 160 },
            styleOverrides: {
              paper: {
                backgroundColor: isDark ? 'rgba(38, 38, 42, 0.94)' : 'rgba(255, 255, 255, 0.96)',
                backdropFilter: 'blur(24px)',
                backgroundImage: 'none',
                borderRadius: isMac ? 12 : 8,
                boxShadow: '0 8px 24px rgba(0, 0, 0, 0.16)',
                border: `1px solid ${tone.divider}`,
              },
            },
          },
          MuiPopover: {
            defaultProps: { transitionDuration: reducedMotion ? 0 : undefined },
            styleOverrides: {
              paper: {
                backgroundColor: isDark ? 'rgba(38, 38, 42, 0.94)' : 'rgba(255, 255, 255, 0.96)',
                backdropFilter: 'blur(24px)',
                backgroundImage: 'none',
                borderRadius: isMac ? 14 : 8,
                border: `1px solid ${tone.divider}`,
              },
            },
          },
          MuiTooltip: { defaultProps: { arrow: true, enterDelay: 400 } },
        },
      }),
    [isDark, primary, tone, reducedMotion],
  );

  useEffect(() => {
    const root = document.documentElement;
    root.style.setProperty('--divider-color', tone.divider);
    root.style.setProperty('--background-color', tone.page);
    root.style.setProperty('--card-color', tone.card);
    root.style.setProperty('--paper-color', tone.paper);
    root.style.setProperty('--sidebar-color', tone.sidebar);
    root.style.setProperty('--selection-color', isDark ? '#3E3E3E' : '#f5f5f5');
    root.style.setProperty('--scroller-color', tone.scroller);
    root.style.setProperty('--primary-main', primary);
    root.style.setProperty('--secondary-main', tone.secondary);
    root.style.setProperty('--background-color-alpha', alpha(primary, 0.1));
    root.style.setProperty('--text-primary', tone.text);
    root.style.colorScheme = isDark ? 'dark' : 'light';
    root.style.zoom = s?.textScale ? String(s.textScale / 100) : '';
    const [r, g, b] = [1, 3, 5].map((i) => parseInt(tone.paper.slice(i, i + 2), 16));
    win.setBackground(r, g, b).catch(() => {});
  }, [tone, primary, isDark, s?.textScale]);

  return theme;
}
