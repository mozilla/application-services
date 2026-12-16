/* This Source Code Form is subject to the terms of the Mozilla Public
* License, v. 2.0. If a copy of the MPL was not distributed with this
* file, You can obtain one at http://mozilla.org/MPL/2.0/.
*/
#[cfg(feature = "stateful")]
use ads_client::{MozAd, MozAdsImage, MozAdsSpoc, MozAdsTile};
#[cfg(feature = "stateful")]
use ads_client::{
    MozAdsClientBuilder, MozAdsEnvironment, MozAdsIABContent, MozAdsIABContentTaxonomy,
    MozAdsPlacementRequestWithCount, MozAdsRequestOptions, PlacementId,
};
#[cfg(feature = "stateful")]
use std::sync::Arc;

#[cfg(feature = "stateful")]
pub const TEST_TIMEOUT_DURATION: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(feature = "stateful")]
fn init_backend() {
    viaduct_backend_rust::viaduct_init_backend_rust();
}

// TODO: Add tests for RecordClick, etc, or remove the functionality for it.

#[cfg(feature = "stateful")]
fn ad_into_image(ad: MozAd) -> Option<MozAdsImage> {
    if let MozAd::Image(item) = ad {
        Some(item)
    } else {
        None
    }
}

#[cfg(feature = "stateful")]
fn ad_into_spoc(ad: MozAd) -> Option<MozAdsSpoc> {
    if let MozAd::Spoc(item) = ad {
        Some(item)
    } else {
        None
    }
}

#[cfg(feature = "stateful")]
fn ad_into_tile(ad: MozAd) -> Option<MozAdsTile> {
    if let MozAd::Tile(item) = ad {
        Some(item)
    } else {
        None
    }
}

#[cfg(feature = "stateful")]
fn prod_client() -> ads_client::MozAdsClient {
    // `store_config` not set here, so a memory-db AdsStore fallback happens (ideal for these tests).
    Arc::new(MozAdsClientBuilder::new())
        .environment(MozAdsEnvironment::Prod)
        .build()
}

#[cfg(feature = "stateful")]
#[test]
#[ignore = "integration test: run manually with -- --ignored"]
fn test_ping_empty() {
    init_backend();
    let client = prod_client();
    client.ping_background_worker(None).unwrap();
}

#[cfg(feature = "stateful")]
#[test]
#[ignore = "integration test: run manually with -- --ignored"]
fn test_contract_image_prod_async() {
    init_backend();

    // Prefetch
    let placement_id = PlacementId::new("mock_billboard_1");
    let client = prod_client();
    let result = client.prefetch_ads(
        vec![MozAdsPlacementRequestWithCount {
            iab_content: None,
            placement_id: placement_id.clone().into(),
            count: 1,
        }],
        None,
    );

    assert!(
        result.is_ok(),
        "Image ad dispatch request failed: {:?}",
        result.err()
    );

    // Ping (waits for queue to clear)
    let ping = client.ping_background_worker(Some(TEST_TIMEOUT_DURATION));
    assert!(ping.is_ok(), "Ping failed: {:?}", ping.err());

    // Query
    let result = client.query_ads(placement_id);
    assert!(result.is_some());
    let result = result.unwrap();
    assert_eq!(result.len(), 1);
    let ad = result.into_iter().next().unwrap();
    ad_into_image(ad).expect("Received ad should be an image");
}

#[cfg(feature = "stateful")]
#[test]
#[ignore = "integration test: run manually with -- --ignored"]
fn test_contract_image_with_categories_prod_async() {
    init_backend();

    // Prefetch
    let placement_id = PlacementId::new("mock_billboard_1");
    let client = prod_client();
    let result = client.prefetch_ads(
        vec![MozAdsPlacementRequestWithCount {
            iab_content: Some(MozAdsIABContent {
                category_ids: vec!["338".to_string()],
                taxonomy: MozAdsIABContentTaxonomy::IAB3_0,
            }),
            count: 1,
            placement_id: placement_id.clone().into(),
        }],
        Some(MozAdsRequestOptions {
            flags: Some(std::collections::HashMap::from([(
                "contextual_placement".to_string(),
                true,
            )])),
            ..Default::default()
        }),
    );

    assert!(
        result.is_ok(),
        "Image ad dispatch request failed: {:?}",
        result.err()
    );

    // Ping (waits for queue to clear)
    let ping = client.ping_background_worker(Some(TEST_TIMEOUT_DURATION));
    assert!(ping.is_ok(), "Ping failed: {:?}", ping.err());

    // Query
    let result = client.query_ads(placement_id);

    assert!(result.is_some());
    let result = result.unwrap();
    assert_eq!(result.len(), 1);
    let ad = result.into_iter().next().unwrap();
    let ad = ad_into_image(ad).expect("Received ad should be an image");
    assert!(ad.url.has_host(), "destination url should be populated");
    assert!(ad.image_url.has_host(), "image url should be populated");
}

#[cfg(feature = "stateful")]
#[test]
#[ignore = "integration test: run manually with -- --ignored"]
fn test_contract_spoc_prod_async() {
    init_backend();

    // Prefetch
    let placement_id = PlacementId::new("mock_spoc_1");
    let client = prod_client();
    let result = client.prefetch_ads(
        vec![MozAdsPlacementRequestWithCount {
            count: 3,
            iab_content: None,
            placement_id: placement_id.clone().into(),
        }],
        None,
    );

    assert!(
        result.is_ok(),
        "Spoc ad dispatch request failed: {:?}",
        result.err()
    );

    // Ping (waits for queue to clear)
    let ping = client.ping_background_worker(Some(TEST_TIMEOUT_DURATION));
    assert!(ping.is_ok(), "Ping failed: {:?}", ping.err());

    // Query
    let result = client.query_ads(placement_id);
    assert!(result.is_some());
    let result = result.unwrap();
    assert_eq!(result.len(), 3);
    for ad in result {
        // Confirm that they are spocs.
        ad_into_spoc(ad).expect("Received ad must be a spoc");
    }
}

#[cfg(feature = "stateful")]
#[test]
#[ignore = "integration test: run manually with -- --ignored"]
fn test_contract_tile_prod_async() {
    init_backend();

    // Prefetch
    let placement_id = PlacementId::new("mock_tile_1");
    let client = prod_client();
    let result = client.prefetch_ads(
        vec![MozAdsPlacementRequestWithCount {
            iab_content: None,
            placement_id: placement_id.clone().into(),
            count: 1,
        }],
        None,
    );

    assert!(
        result.is_ok(),
        "Tile ad dispatch request failed: {:?}",
        result.err()
    );

    // Ping (waits for queue to clear)
    let ping = client.ping_background_worker(Some(TEST_TIMEOUT_DURATION));
    assert!(ping.is_ok(), "Ping failed: {:?}", ping.err());

    // Query
    let result = client.query_ads(placement_id);
    assert!(result.is_some());
    let result = result.unwrap();
    assert_eq!(result.len(), 1);
    let ad = result.into_iter().next().unwrap();
    ad_into_tile(ad).expect("Received ad should be an tile");
}

#[cfg(feature = "stateful")]
#[test]
#[ignore = "integration test: run manually with -- --ignored"]
fn test_contract_tile_ohttp_prod_async() {
    init_backend();
    viaduct::ohttp::configure_ohttp_channel(
        "ads-client".to_string(),
        viaduct::ohttp::OhttpConfig {
            relay_url: "https://mozilla-ohttp.fastly-edge.com/".to_string(),
            gateway_host: "prod.ohttp-gateway.prod.webservices.mozgcp.net".to_string(),
        },
    )
    .expect("OHTTP channel configuration should succeed");

    // Prefetch
    let placement_id = PlacementId::new("mock_tile_1");
    let client = prod_client();
    let result = client.prefetch_ads(
        vec![MozAdsPlacementRequestWithCount {
            iab_content: None,
            placement_id: placement_id.clone().into(),
            count: 1,
        }],
        Some(MozAdsRequestOptions {
            ohttp: Some(true),
            ..Default::default()
        }),
    );

    assert!(
        result.is_ok(),
        "Tile ad dispatch request failed: {:?}",
        result.err()
    );

    // Ping (waits for queue to clear)
    let ping = client.ping_background_worker(Some(TEST_TIMEOUT_DURATION));
    assert!(ping.is_ok(), "Ping failed: {:?}", ping.err());

    // Query
    let result = client.query_ads(placement_id);
    assert!(
        result.is_some(),
        "OHTTP response should contain mock_tile_1"
    );
    let result = result.unwrap();
    assert_eq!(result.len(), 1);
    let ad = result.into_iter().next().unwrap();
    ad_into_tile(ad).expect("Received ad should be an tile");
}

#[cfg(feature = "stateful")]
#[test]
#[ignore = "integration test: run manually with -- --ignored"]
fn test_contract_multi_ad_type_prod_async() {
    init_backend();

    // Prefetch
    let placement_image_id = PlacementId::new("mock_billboard_1");
    let placement_spoc_id = PlacementId::new("mock_spoc_1");
    let placement_tile_id = PlacementId::new("mock_tile_1");
    let client = prod_client();
    let result = client.prefetch_ads(
        vec![
            MozAdsPlacementRequestWithCount {
                iab_content: None,
                placement_id: placement_image_id.clone().into(),
                count: 1,
            },
            MozAdsPlacementRequestWithCount {
                iab_content: None,
                placement_id: placement_spoc_id.clone().into(),
                count: 4,
            },
            MozAdsPlacementRequestWithCount {
                iab_content: None,
                placement_id: placement_tile_id.clone().into(),
                count: 1,
            },
        ],
        None,
    );

    assert!(
        result.is_ok(),
        "Image ad dispatch request failed: {:?}",
        result.err()
    );

    // Ping (waits for queue to clear)
    let ping = client.ping_background_worker(Some(TEST_TIMEOUT_DURATION));
    assert!(ping.is_ok(), "Ping failed: {:?}", ping.err());

    // Query
    let result = client.query_ads(placement_image_id);
    assert!(result.is_some());
    let result = result.unwrap();
    assert_eq!(result.len(), 1);
    let ad = result.into_iter().next().unwrap();
    ad_into_image(ad).expect("Received ad should be an image");

    let result = client.query_ads(placement_spoc_id);
    assert!(result.is_some());
    let result = result.unwrap();
    assert_eq!(result.len(), 4);
    let ad = result.into_iter().next().unwrap();
    ad_into_spoc(ad).expect("Received ad should be an spoc");

    let result = client.query_ads(placement_tile_id);
    assert!(result.is_some());
    let result = result.unwrap();
    assert_eq!(result.len(), 1);
    let ad = result.into_iter().next().unwrap();
    ad_into_tile(ad).expect("Received ad should be an tile");
}
