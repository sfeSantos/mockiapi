/** The colour themes of the dashboard. The first one is the default. */
export const THEMES = ['green', 'blue', 'gray', 'black'] as const;
export type Theme = (typeof THEMES)[number];

export const THEME_LABELS: Record<Theme, string> = {
    green: 'Green',
    blue: 'Blue',
    gray: 'Gray',
    black: 'Black',
};

const DEFAULT_THEME: Theme = 'green';
const STORAGE_KEY = 'mockiapi.theme';

/** The theme chosen on an earlier visit. Storage can be unavailable, so it is optional. */
export function storedTheme(): Theme {
    try {
        const stored = localStorage.getItem(STORAGE_KEY);

        return THEMES.find((theme) => theme === stored) ?? DEFAULT_THEME;
    } catch {
        return DEFAULT_THEME;
    }
}

export function storeTheme(theme: Theme): void {
    try {
        localStorage.setItem(STORAGE_KEY, theme);
    } catch {
        // The choice just does not survive a reload.
    }
}

/** Puts the theme on the document, where the stylesheet picks its colours from. */
export function applyTheme(theme: Theme): void {
    document.documentElement.dataset.theme = theme;
}
