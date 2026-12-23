//! ガラスの面。浮いた部品（構成・上部の操作・メニュー）だけに使う。

use gpui::{AnyElement, BackdropStyle, IntoElement, Styled, canvas};

use crate::theme::{self, Theme};

/// 親要素いっぱいにガラスを敷く。最初の子として置き、文字などは後に続ける。
/// 親には `relative()` か `absolute()` と、同じ角丸を指定しておくこと。
pub fn surface(theme: &Theme, large: bool, radius: f32) -> AnyElement {
    let amount = f32::from(theme.glass) / 100.;
    let style = if large {
        lens_panel(radius, theme.dark, amount)
    } else {
        lens_control(radius, theme.dark, amount)
    };
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let mut style = style;
            style.opacity *= window.element_opacity();
            window.paint_backdrop(bounds, style);
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// ガラスの量が 0・初期値・1 のときの値を結ぶ。初期値の近くで細かく選べるようにする。
fn blend(amount: f32, [low, middle, high]: [f32; 3]) -> f32 {
    const MIDDLE: f32 = 0.3;
    let amount = amount.clamp(0., 1.);
    if amount < MIDDLE {
        low + (middle - low) * (amount / MIDDLE)
    } else {
        middle + (high - middle) * ((amount - MIDDLE) / (1. - MIDDLE))
    }
}

/// レンズ状のガラス。`amount` は 0（ほぼ曇りガラス）から 1（透けてよく曲がる）まで。
pub fn lens_panel(radius: f32, dark: bool, amount: f32) -> BackdropStyle {
    let at = |values| blend(amount, values);
    let tint = at([0.88, 0.58, 0.05]);
    BackdropStyle {
        tint: if dark { [0.17, 0.17, 0.185, tint] } else { [1.0, 1.0, 1.0, tint] },
        corner_radius: radius,
        bevel: at([12.0, 14.0, 26.0]),
        refraction: at([8.0, 20.0, 54.0]),
        // 100 でも、下の文字がそのまま読めて操作の文字と混ざることがないようにする。
        blur: at([30.0, 20.0, 8.0]),
        rim: if dark { at([0.20, 0.30, 0.75]) } else { at([0.60, 0.75, 1.0]) },
        saturation: at([1.10, 1.25, 1.50]),
        opacity: 1.0,
        dispersion: at([0.0, 0.10, 0.70]),
        glow: [0.0; 4],
        merge: 0.0,
        shadow: if dark { 0.26 } else { 0.09 },
        shadow_size: 36.0,
        limit: theme::limit(dark),
        lens: 1.0,
        gloss: at([0.0, 0.0, 0.35]),
        bleed: at([0.04, 0.12, 0.50]),
        _pad: 0.0,
    }
}

/// レンズ状のガラスの、ボタンなど小さな部品向け。
pub fn lens_control(radius: f32, dark: bool, amount: f32) -> BackdropStyle {
    let panel = lens_panel(radius, dark, amount);
    BackdropStyle {
        bevel: panel.bevel * 0.62,
        refraction: panel.refraction * 0.65,
        blur: panel.blur * 0.6,
        shadow: panel.shadow * 0.8,
        shadow_size: 18.0,
        ..panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn more_glass_is_clearer() {
        let styles = [0., 0.3, 0.65, 1.].map(|amount| lens_panel(16., false, amount));
        for pair in styles.windows(2) {
            assert!(pair[0].tint[3] > pair[1].tint[3]);
            assert!(pair[0].blur > pair[1].blur);
            assert!(pair[0].refraction < pair[1].refraction);
        }
    }
}
