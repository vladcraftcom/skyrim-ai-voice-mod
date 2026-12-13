use async_trait::async_trait;
use domain::{DomainResult, NpcProfile, TTSPort, TtsResult, VoiceProfile};

/// Profile-ready text-first TTS adapter (resolves deterministic per-NPC voice profiles
/// with optional voice-clone reference hook; audio synthesis plugs in during Milestone 2).
#[derive(Debug, Default, Clone)]
pub struct ProfileStubTtsAdapter;

#[async_trait]
impl TTSPort for ProfileStubTtsAdapter {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
        if let Some(profile) = &npc.voice_profile {
            return profile.clone();
        }
        VoiceProfile {
            voice_id: format!(
                "archetype_{}_{}",
                npc.race.to_lowercase(),
                npc.gender.to_lowercase()
            ),
            race: npc.race.clone(),
            gender: npc.gender.clone(),
            pitch: 1.0,
            clone_reference_path: None,
        }
    }

    async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
        let duration_ms = (text.chars().count() as u64 * 45).clamp(600, 15_000);
        Ok(TtsResult {
            audio_path: None,
            duration_ms,
            voice_profile: profile.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolves_explicit_profile_or_deterministic_archetype() {
        let tts = ProfileStubTtsAdapter;
        let generic = NpcProfile {
            id: "alvor".into(),
            name: "Alvor".into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "riverwood".into(),
            factions: vec![],
            traits: vec![],
            base_lore: "Blacksmith".into(),
            player_relationship: 0.0,
            capabilities: vec![],
            voice_profile: None,
            backstory: String::new(),
            motivations: vec![],
            values_and_taboos: vec![],
            speech_style: String::new(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
            birthsign: None,
        };
        let profile = tts.resolve_voice_profile(&generic);
        assert_eq!(profile.voice_id, "archetype_nord_male");

        let res = tts.synthesize("Need something forged?", &profile).await.unwrap();
        assert!(res.duration_ms >= 600);
        assert_eq!(res.audio_path, None);
    }
}
