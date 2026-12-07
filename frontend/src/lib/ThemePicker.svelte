<script lang="ts">
    import { applyTheme, storedTheme, storeTheme, THEMES, THEME_LABELS } from './theme';
    import type { Theme } from './theme';

    let current = $state<Theme>(storedTheme());

    function choose(theme: Theme) {
        current = theme;
        applyTheme(theme);
        storeTheme(theme);
    }
</script>

<div class="theme-picker">
    <span id="theme-label">theme</span>
    <div class="themes" role="group" aria-labelledby="theme-label">
        {#each THEMES as theme}
            <button
                type="button"
                class="theme-option"
                class:active={current === theme}
                aria-pressed={current === theme}
                onclick={() => choose(theme)}
            >
                <span class="swatch swatch-{theme}" aria-hidden="true"></span>
                {THEME_LABELS[theme]}
            </button>
        {/each}
    </div>
</div>
