use super::*;
#[derive(Default)]
pub(in crate::app) struct RuntimeNotices {
    gps_rx: Option<Receiver<(f64, f64)>>,
    dependency_rx: Option<Receiver<String>>,
    dependency: Option<String>,
    gps: Option<(String, Instant)>,
}
impl RuntimeNotices {
    pub(in crate::app) fn listen(
        &mut self,
        dependency: Receiver<String>,
        gps: Receiver<(f64, f64)>,
    ) {
        *self = Self {
            dependency_rx: Some(dependency),
            gps_rx: Some(gps),
            ..Self::default()
        };
    }
    pub(in crate::app) fn gps_banner(&mut self, running: bool, now: Instant) -> Option<&str> {
        frame_policy::visible_notice(&mut self.gps, running, now)
    }
    pub(in crate::app) fn poll_dependency_notice(&mut self, ctx: &egui::Context) {
        if self.dependency.is_none() {
            if let Some(rx) = &self.dependency_rx {
                if let Ok(message) = rx.try_recv() {
                    self.dependency = Some(message);
                }
            }
        }
        if let Some(message) = self.dependency.clone() {
            egui::Window::new("PocketPC/WinMobile dependency")
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .collapsible(false)
                .resizable(true)
                .show(ctx, |ui| {
                    ui.label(message);
                    if crate::controller_ui::button(ui, "OK").clicked() {
                        self.dependency = None;
                    }
                });
        }
    }
    pub(in crate::app) fn poll_gps_notices(&mut self) {
        if let Some(rx) = &self.gps_rx {
            while let Ok((lat, lon)) = rx.try_recv() {
                self.gps = Some((
                    format!(
                        "Fake GPS position refreshed!\nLatitude: {lat:.6}\nLongitude: {lon:.6}"
                    ),
                    Instant::now() + Duration::from_secs(3),
                ));
            }
        }
    }
}
#[test]
fn a_new_session_retires_both_previous_notice_channels() {
    let mut n = RuntimeNotices::default();
    let (old_d, d) = mpsc::channel();
    let (old_g, g) = mpsc::channel();
    n.listen(d, g);
    old_g.send((1., 2.)).unwrap();
    n.poll_gps_notices();
    assert!(n.gps_banner(true, Instant::now()).is_some());
    let (_, d) = mpsc::channel();
    let (_, g) = mpsc::channel();
    n.listen(d, g);
    assert!(n.gps_banner(true, Instant::now()).is_none());
    assert!(old_d.send("stale".into()).is_err());
    assert!(old_g.send((3., 4.)).is_err());
}
