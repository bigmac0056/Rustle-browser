use rustle_core::TabView;

/// Stage-2 capabilities needed by browser chrome, independent of any native engine.
/// Script evaluation is host-only; this trait is never exported to web content.
pub trait NavigationView: TabView {
    fn url(&self) -> Result<String, Self::Error>;
    fn load_url(&self, url: &str) -> Result<(), Self::Error>;
    fn go_back(&self) -> Result<(), Self::Error>;
    fn go_forward(&self) -> Result<(), Self::Error>;
    fn can_go_back(&self) -> Result<bool, Self::Error>;
    fn can_go_forward(&self) -> Result<bool, Self::Error>;
    fn reload(&self) -> Result<(), Self::Error>;
    fn focus(&self) -> Result<(), Self::Error>;
    #[cfg(debug_assertions)]
    fn open_devtools(&self);
    fn zoom(&self, scale: f64) -> Result<(), Self::Error>;
    fn evaluate_script(&self, js: &str) -> Result<(), Self::Error>;
    fn evaluate_script_with_callback(
        &self,
        js: &str,
        reply: impl Fn(String) + Send + 'static,
    ) -> Result<(), Self::Error>;
}
