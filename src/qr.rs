//! QR code decoding with zbar, run alongside OCR on the same in-memory image.
//!
//! Only the QR symbology is enabled: with every barcode type on, dense screen
//! text false-positives as EAN or Code 39 (the same choice as `omarchy-capture-qr`).
//! QR payloads often carry secrets (otpauth:// 2FA URIs, Wi-Fi passwords), so the
//! caller copies them as sensitive and never shows them in a notification.

use crate::proc::cmd;

pub async fn decode(image: &[u8]) -> Option<String> {
    let output = cmd("zbarimg")
        .args(["-q", "--raw", "-Sdisable", "-Sqrcode.enable", "-"])
        .stdin(image.to_vec())
        .timeout_ms(5000)
        .run()
        .await
        .ok()?;
    if !output.status.success() {
        return None; // exit 4: no symbol found
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn qr_ppm(payload: &str) -> Option<Vec<u8>> {
        if !crate::capture::on_path("qrencode") || !crate::capture::on_path("magick") {
            return None;
        }
        let png = cmd("qrencode")
            .args(["-o", "-", "-s", "6", payload])
            .run()
            .await
            .ok()?
            .stdout;
        // 8-bit RGB like grim's output (magick would otherwise write a maxval-1 bitmap PPM).
        let ppm = cmd("magick")
            .args(["png:-", "-depth", "8", "-type", "TrueColor", "ppm:-"])
            .stdin(png)
            .run()
            .await
            .ok()?;
        Some(ppm.stdout)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn decodes_qr_from_ppm_on_stdin() {
        if !crate::capture::on_path("zbarimg") {
            return;
        }
        let Some(ppm) = qr_ppm("otpauth://totp/demo?secret=JBSWY3DPEHPK3PXP").await else {
            return;
        };
        assert_eq!(
            decode(&ppm).await.as_deref(),
            Some("otpauth://totp/demo?secret=JBSWY3DPEHPK3PXP")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn plain_image_has_no_qr() {
        if !crate::capture::on_path("zbarimg") {
            return;
        }
        let mut ppm = b"P6\n32 32\n255\n".to_vec();
        ppm.extend(std::iter::repeat_n(200u8, 32 * 32 * 3));
        assert_eq!(decode(&ppm).await, None);
    }
}
