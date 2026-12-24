use super::*;

#[tokio::test]
async fn closing_a_lifetime_rejects_old_admission_after_reopen() {
    let fx = EngineFixture::new_async().await;
    let old = fx.engine.life_ticket().unwrap();
    fx.engine.shutdown().await;
    assert!(fx.engine.life_ticket().is_err());
    fx.engine
        .init_async(fx.dir.path().to_str().unwrap(), 17)
        .await
        .unwrap();
    assert!(fx.engine.stop_listeners_with(old).await.is_err());
    assert!(
        fx.engine
            .stop_listeners_with(fx.engine.life_ticket().unwrap())
            .await
            .is_ok()
    );
    fx.engine.shutdown().await;
}
