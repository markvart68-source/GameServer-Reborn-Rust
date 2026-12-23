//! Protobuf zprávy hry generované při buildu z `proto/TappedOut.proto`
//! (náhrada za `src/lib/protobuf.js` / protobufjs originálu).
//!
//! Vygenerované typy jsou v modulu [`data`] podle `package Data;`.

pub mod data {
    include!(concat!(env!("OUT_DIR"), "/data.rs"));
}

/// Descriptor set generovaný při buildu pro prost-reflect.
pub const FILE_DESCRIPTOR_SET: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/descriptor.bin"));

/// Převede uložený LandMessage na JSON jako `LandMessage.toObject`
/// v originálu (longs/enums jako stringy, defaulty i prázdná pole).
/// Kanonický protobuf JSON mapping prost-reflect se tomu blíží;
/// názvy polí zůstávají camelCase z .proto.
pub fn land_message_to_json(bytes: &[u8]) -> Result<serde_json::Value, String> {
    use prost_reflect::{DescriptorPool, DynamicMessage, SerializeOptions};

    let pool = DescriptorPool::decode(FILE_DESCRIPTOR_SET)
        .map_err(|err| format!("descriptor pool: {err}"))?;
    let descriptor = pool
        .get_message_by_name("Data.LandMessage")
        .ok_or_else(|| "Data.LandMessage nenalezen v descriptoru".to_owned())?;
    let message = DynamicMessage::decode(descriptor, bytes)
        .map_err(|err| format!("decode LandMessage: {err}"))?;
    let mut serializer = serde_json::Serializer::new(Vec::new());
    let options = SerializeOptions::new().skip_default_fields(false);
    message
        .serialize_with_options(&mut serializer, &options)
        .map_err(|err| format!("serializace LandMessage: {err}"))?;
    let json = serializer.into_inner();
    serde_json::from_slice(&json).map_err(|err| format!("JSON LandMessage: {err}"))
}

#[cfg(test)]
mod tests {
    use prost::Message;

    use super::data;

    #[test]
    fn users_response_message_roundtrip() {
        let original = data::UsersResponseMessage {
            user: Some(data::UserIndirectData {
                user_id: Some("1000000000000".to_owned()),
                telemetry_id: None,
            }),
            token: Some(data::TokenData {
                session_key: Some("tajny-klic".to_owned()),
                expiration_date: Some(1_700_000_000),
            }),
        };

        let bytes = original.encode_to_vec();
        let decoded = data::UsersResponseMessage::decode(bytes.as_slice()).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn land_message_to_json_includes_defaults() {
        let land = data::LandMessage {
            id: Some("123".to_owned()),
            ..Default::default()
        };
        let json = super::land_message_to_json(&land.encode_to_vec()).unwrap();
        assert_eq!(json["id"], "123");
        // Prázdná pole se vypisují; nenastavená optional skalární pole
        // prost-reflect na rozdíl od protobufjs defaults:true vynechává.
        assert_eq!(json["buildingData"], serde_json::json!([]));
    }

    #[test]
    fn client_config_response_roundtrip() {
        let original = data::ClientConfigResponse {
            items: vec![data::client_config_response::ClientConfigItem {
                client_config_id: Some(1),
                name: Some("event".to_owned()),
                value: Some("christmas".to_owned()),
            }],
        };

        let bytes = original.encode_to_vec();
        let decoded = data::ClientConfigResponse::decode(bytes.as_slice()).unwrap();
        assert_eq!(decoded, original);
    }
}
