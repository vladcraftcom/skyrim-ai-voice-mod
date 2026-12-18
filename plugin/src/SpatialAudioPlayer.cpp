// Windows 10+ XAudio2 2.9 / X3DAudio requires _WIN32_WINNT >= 0x0602 (Windows 8+).
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define _WIN32_WINNT 0x0A00

#include "SpatialAudioPlayer.h"

#include <SKSE/SKSE.h>
#include <Windows.h>
#include <xaudio2.h>
#include <x3daudio.h>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstring>
#include <fstream>
#include <memory>

namespace {
    // Skyrim SE world units: ~70 units per meter (Z-up, Y-forward).
    constexpr float kSkyrimUnitsPerMeter = 70.0f;
    constexpr float kMaxAudibleDistanceMeters = 30.0f;
    constexpr float kPiOver4 = 0.78539816339f;

    // Computes true 3D stereo panning + inverse-distance rolloff + rear-head attenuation
    // directly in Skyrim's right-handed Z-up coordinate frame (fixes journal#660).
    void ApplySpatialMix(
        IXAudio2SourceVoice* voice,
        IXAudio2MasteringVoice* mastering,
        uint32_t srcChannels,
        uint32_t dstChannels,
        const SpatialAudioPlayer::SpatialSnapshot& snap,
        std::vector<float>& matrixBuf,
        float* outDistMeters = nullptr,
        float* outPan = nullptr)
    {
        if (!voice || !mastering || srcChannels == 0 || dstChannels == 0 || !snap.hasEmitter) {
            return;
        }
        const float dx = (snap.emitterPos.x - snap.listenerPos.x) / kSkyrimUnitsPerMeter;
        const float dy = (snap.emitterPos.y - snap.listenerPos.y) / kSkyrimUnitsPerMeter;
        const float dz = (snap.emitterPos.z - snap.listenerPos.z) / kSkyrimUnitsPerMeter;
        const float dist = std::sqrt(dx * dx + dy * dy + dz * dz);
        if (outDistMeters) *outDistMeters = dist;

        // Normalize listener forward & up vectors in Skyrim's Z-up frame.
        float fx = snap.listenerFront.x, fy = snap.listenerFront.y, fz = snap.listenerFront.z;
        const float flen = std::sqrt(fx * fx + fy * fy + fz * fz);
        if (flen > 1e-4f) { fx /= flen; fy /= flen; fz /= flen; } else { fx = 0.0f; fy = 1.0f; fz = 0.0f; }

        float ux = snap.listenerTop.x, uy = snap.listenerTop.y, uz = snap.listenerTop.z;
        const float ulen = std::sqrt(ux * ux + uy * uy + uz * uz);
        if (ulen > 1e-4f) { ux /= ulen; uy /= ulen; uz /= ulen; } else { ux = 0.0f; uy = 0.0f; uz = 1.0f; }

        // Right vector = cross(front, up) in right-handed Z-up space (+X right when facing +Y).
        float rx = fy * uz - fz * uy;
        float ry = fz * ux - fx * uz;
        float rz = fx * uy - fy * ux;
        const float rlen = std::sqrt(rx * rx + ry * ry + rz * rz);
        if (rlen > 1e-4f) { rx /= rlen; ry /= rlen; rz /= rlen; } else { rx = 1.0f; ry = 0.0f; rz = 0.0f; }

        float pan = 0.0f;
        float frontDot = 1.0f;
        if (dist > 0.15f) {
            const float invD = 1.0f / dist;
            const float nx = dx * invD;
            const float ny = dy * invD;
            const float nz = dz * invD;
            pan = std::clamp(nx * rx + ny * ry + nz * rz, -1.0f, 1.0f);
            frontDot = std::clamp(nx * fx + ny * fy + nz * fz, -1.0f, 1.0f);
        }
        if (outPan) *outPan = pan;

        // Realistic inverse-distance rolloff: 100% within 1.5m, ~50% at 6m, ~18% at 13m, 0% beyond 30m.
        float atten = 0.0f;
        if (dist < kMaxAudibleDistanceMeters) {
            const float excess = (std::max)(0.0f, dist - 1.5f);
            atten = 1.0f / (1.0f + std::pow(excess / 4.5f, 1.6f));
            // Smooth fade-out in the final 4m so voices never hard-clip.
            if (dist > kMaxAudibleDistanceMeters - 4.0f) {
                atten *= std::clamp((kMaxAudibleDistanceMeters - dist) / 4.0f, 0.0f, 1.0f);
            }
        }
        // Subtle rear-head muffling when speaking NPC is behind the player.
        if (frontDot < 0.0f) {
            atten *= (1.0f + frontDot * 0.22f); // 0.78 directly behind
        }

        // Constant-power stereo panning with strong ear separation (0.14 minimum crossfeed).
        const float angle = (pan + 1.0f) * kPiOver4; // 0 (full left) .. pi/2 (full right)
        const float leftGain = (std::max)(0.14f, std::cos(angle)) * atten;
        const float rightGain = (std::max)(0.14f, std::sin(angle)) * atten;

        matrixBuf.assign(dstChannels * srcChannels, 0.0f);
        const float srcNorm = 1.0f / static_cast<float>(srcChannels);
        for (uint32_t d = 0; d < dstChannels; ++d) {
            float g = atten;
            if (dstChannels >= 2) {
                if (d == 0) g = leftGain;
                else if (d == 1) g = rightGain;
                else if (d == 2) g = (1.0f - std::abs(pan)) * atten * 0.6f; // center
                else if (d == 3) g = 0.0f; // LFE
                else g = ((d % 2 == 0) ? leftGain : rightGain) * 0.5f;
            }
            for (uint32_t s = 0; s < srcChannels; ++s) {
                matrixBuf[d * srcChannels + s] = g * srcNorm;
            }
        }
        voice->SetOutputMatrix(mastering, srcChannels, dstChannels, matrixBuf.data());
    }

    struct ParsedWav {
        WAVEFORMATEX format{};
        std::vector<uint8_t> pcmData;
    };

    bool ParsePcmWavFile(const std::string& path, ParsedWav& out) {
        std::ifstream f(path, std::ios::binary | std::ios::ate);
        if (!f.is_open()) {
            return false;
        }
        const std::streamsize fileSize = f.tellg();
        if (fileSize < 44) {
            return false;
        }
        f.seekg(0, std::ios::beg);
        std::vector<uint8_t> raw(static_cast<size_t>(fileSize));
        if (!f.read(reinterpret_cast<char*>(raw.data()), fileSize)) {
            return false;
        }
        if (std::memcmp(raw.data(), "RIFF", 4) != 0 || std::memcmp(raw.data() + 8, "WAVE", 4) != 0) {
            return false;
        }

        bool foundFmt = false;
        bool foundData = false;
        size_t offset = 12;
        while (offset + 8 <= raw.size()) {
            const char* chunkId = reinterpret_cast<const char*>(raw.data() + offset);
            uint32_t chunkSize = 0;
            std::memcpy(&chunkSize, raw.data() + offset + 4, sizeof(uint32_t));
            const size_t payloadOffset = offset + 8;
            const bool isDataChunk = (std::memcmp(chunkId, "data", 4) == 0);
            if (!isDataChunk && payloadOffset + chunkSize > raw.size()) {
                break;
            }

            if (std::memcmp(chunkId, "fmt ", 4) == 0 && chunkSize >= 16) {
                std::memset(&out.format, 0, sizeof(WAVEFORMATEX));
                std::memcpy(&out.format, raw.data() + payloadOffset, std::min<size_t>(chunkSize, sizeof(WAVEFORMATEX)));
                out.format.cbSize = 0;
                if (out.format.wFormatTag == WAVE_FORMAT_PCM && out.format.nChannels >= 1 && out.format.nSamplesPerSec > 0) {
                    foundFmt = true;
                }
            } else if (isDataChunk && payloadOffset < raw.size()) {
                // Handle streaming WAV headers (e.g. OpenAI /v1/audio/speech) where data chunkSize may be 0xFFFFFFFF
                const size_t avail = raw.size() - payloadOffset;
                const size_t actualSize = (chunkSize == 0xFFFFFFFFu || chunkSize > avail) ? avail : static_cast<size_t>(chunkSize);
                if (actualSize > 0) {
                    out.pcmData.assign(raw.begin() + payloadOffset, raw.begin() + payloadOffset + actualSize);
                    foundData = true;
                }
                if (chunkSize == 0xFFFFFFFFu || chunkSize > avail) {
                    break;
                }
            }

            const size_t padded = static_cast<size_t>(chunkSize) + (chunkSize % 2);
            offset = payloadOffset + padded;
        }

        return foundFmt && foundData && !out.pcmData.empty();
    }

    // Converts Skyrim Z-up coordinates (units) to X3DAudio left-handed Y-up (meters).
    X3DAUDIO_VECTOR ToX3DPosition(const SpatialAudioPlayer::Vec3& p) {
        return X3DAUDIO_VECTOR{
            p.x / kSkyrimUnitsPerMeter,
            p.z / kSkyrimUnitsPerMeter,
            p.y / kSkyrimUnitsPerMeter
        };
    }

    X3DAUDIO_VECTOR NormalizeVec(X3DAUDIO_VECTOR v, X3DAUDIO_VECTOR fallback) {
        const float len = std::sqrt(v.x * v.x + v.y * v.y + v.z * v.z);
        if (len < 1e-4f) {
            return fallback;
        }
        return X3DAUDIO_VECTOR{v.x / len, v.y / len, v.z / len};
    }

    RE::Actor* ResolveActorOnMainThread(RE::FormID formId) {
        if (formId == 0) {
            return nullptr;
        }
        if (auto* direct = RE::TESForm::LookupByID<RE::Actor>(formId)) {
            return direct;
        }
        // Fallback: match by ActorBase FormID among active high-process actors in loaded cells.
        if (auto* procLists = RE::ProcessLists::GetSingleton()) {
            for (const auto& handle : procLists->highActorHandles) {
                auto actorPtr = handle.get();
                auto* actor = actorPtr.get();
                if (!actor) continue;
                if (auto* base = actor->GetActorBase(); base && base->GetFormID() == formId) {
                    return actor;
                }
            }
        }
        return nullptr;
    }

    struct ActiveVoice {
        IXAudio2SourceVoice* voice = nullptr;
        std::vector<uint8_t> pcmData;
        std::deque<std::vector<uint8_t>> streamBuffers;
        std::string streamId;
        std::string subtitleText;
        bool isStream = false;
        bool streamEof = false;
        bool stanceEngaged = false;
        bool subtitleActive = false;
        float latestStreamRms = 0.0f;
        uint32_t lipSyncTick = 0;
        uint32_t sampleRate = 24000;
        uint32_t bitsPerSample = 16;
        std::chrono::steady_clock::time_point lastStreamActivity = std::chrono::steady_clock::now();
        std::chrono::steady_clock::time_point lastStanceRefresh = std::chrono::steady_clock::now();
        std::chrono::steady_clock::time_point lastLipSyncTick = std::chrono::steady_clock::now();
        uint32_t srcChannels = 1;
        RE::FormID actorFormId = 0;
        bool spatial3d = true;
        std::shared_ptr<std::mutex> snapMutex = std::make_shared<std::mutex>();
        std::shared_ptr<SpatialAudioPlayer::SpatialSnapshot> snapshot =
            std::make_shared<SpatialAudioPlayer::SpatialSnapshot>();
        std::shared_ptr<std::atomic<bool>> refreshInFlight =
            std::make_shared<std::atomic<bool>>(false);
    };

    // M40-2 (journal#720, #742): Compute normalized RMS amplitude (0.0..1.0) from 16-bit PCM samples.
    float ComputePcm16Rms(const uint8_t* data, size_t byteLen) {
        if (!data || byteLen < 4) return 0.0f;
        const size_t sampleCount = byteLen / 2;
        const size_t step = (std::max<size_t>)(1, sampleCount / 256);
        double sumSq = 0.0;
        size_t counted = 0;
        for (size_t i = 0; i < sampleCount; i += step) {
            int16_t s = 0;
            std::memcpy(&s, data + i * 2, sizeof(int16_t));
            const double norm = static_cast<double>(s) / 32768.0;
            sumSq += norm * norm;
            counted++;
        }
        if (counted == 0) return 0.0f;
        const float rms = static_cast<float>(std::sqrt(sumSq / static_cast<double>(counted)));
        return std::clamp(rms * 4.5f, 0.0f, 1.0f);
    }

    // M40-2 (journal#720, #742): Audio-driven mouth lip-sync via BSFaceGenAnimationData phonemes.
    void ApplyLipSyncOnMainThread(RE::FormID actorFormId, float amplitude, uint32_t tick) {
        auto* actor = ResolveActorOnMainThread(actorFormId);
        if (!actor || actor->IsDead()) return;
        auto* fg = actor->GetFaceGenAnimationData();
        if (!fg) return;

        using Ph = RE::BSFaceGenKeyframeMultiple::Phoneme;
        if (amplitude < 0.04f) {
            fg->phenomeKeyFrame.SetValue(Ph::Aah, 0.0f);
            fg->phenomeKeyFrame.SetValue(Ph::BigAah, 0.0f);
            fg->phenomeKeyFrame.SetValue(Ph::Oh, 0.0f);
            fg->phenomeKeyFrame.SetValue(Ph::I, 0.0f);
            fg->phenomeKeyFrame.isUpdated = true;
            return;
        }
        // Modulate vowel shapes subtly with tick so mouth articulation looks natural, not static.
        const float wave = 0.5f + 0.5f * std::sin(static_cast<float>(tick) * 0.65f);
        const float aah = std::clamp(amplitude * (0.55f + 0.35f * wave), 0.0f, 0.95f);
        const float bigAah = std::clamp(amplitude * 0.45f * (1.0f - wave), 0.0f, 0.70f);
        const float oh = std::clamp(amplitude * 0.35f * wave, 0.0f, 0.60f);
        const float ih = std::clamp(amplitude * 0.25f * (1.0f - wave), 0.0f, 0.45f);

        fg->phenomeKeyFrame.SetValue(Ph::Aah, aah);
        fg->phenomeKeyFrame.SetValue(Ph::BigAah, bigAah);
        fg->phenomeKeyFrame.SetValue(Ph::Oh, oh);
        fg->phenomeKeyFrame.SetValue(Ph::I, ih);
        fg->phenomeKeyFrame.isUpdated = true;
    }

    void ResetLipSyncOnMainThread(RE::FormID actorFormId) {
        auto* actor = ResolveActorOnMainThread(actorFormId);
        if (!actor) return;
        if (auto* fg = actor->GetFaceGenAnimationData()) {
            fg->Reset(0.0f, false, true, false, false);
        }
    }

    void ScheduleLipSync(RE::FormID actorFormId, float amplitude, uint32_t tick) {
        if (actorFormId == 0) return;
        if (auto* taskIfc = SKSE::GetTaskInterface()) {
            taskIfc->AddTask([actorFormId, amplitude, tick]() {
                ApplyLipSyncOnMainThread(actorFormId, amplitude, tick);
            });
        }
    }

    void ScheduleLipSyncReset(RE::FormID actorFormId) {
        if (actorFormId == 0) return;
        if (auto* taskIfc = SKSE::GetTaskInterface()) {
            taskIfc->AddTask([actorFormId]() {
                ResetLipSyncOnMainThread(actorFormId);
            });
        }
    }

    // M40-2 (journal#721, #742): Native vanilla-style Skyrim bottom subtitles via RE::SubtitleManager.
    void ScheduleSubtitle(RE::FormID actorFormId, const std::string& text, bool show) {
        if (actorFormId == 0) return;
        if (auto* taskIfc = SKSE::GetTaskInterface()) {
            taskIfc->AddTask([actorFormId, text, show]() {
                auto* subMgr = RE::SubtitleManager::GetSingleton();
                auto* actor = ResolveActorOnMainThread(actorFormId);
                if (!subMgr || !actor) return;
                if (show && !text.empty()) {
                    subMgr->AddSubtitle(actor, text.c_str(), true);
                    SKSE::log::info("SpatialAudioPlayer: subtitle shown (actor=0x{:08X}, chars={})", actorFormId, text.size());
                } else {
                    subMgr->RemoveSubtitle(actor);
                    SKSE::log::info("SpatialAudioPlayer: subtitle cleared (actor=0x{:08X})", actorFormId);
                }
            });
        }
    }

    // M40-1 (journal#720, #741): Stop non-combat NPC movement, turn toward player, and hold gaze
    // for the full duration of speech; release cleanly on speech finish or combat start.
    void ApplySpeakingStanceOnMainThread(RE::FormID actorFormId, bool engage, bool isInitialEngage) {
        auto* actor = ResolveActorOnMainThread(actorFormId);
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!actor || !player || actor == player || actor->IsDead()) {
            return;
        }
        auto& rt = actor->GetActorRuntimeData();
        if (engage) {
            if (actor->IsInCombat()) {
                rt.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
                rt.boolBits.reset(RE::Actor::BOOL_BITS::kShouldRotateToTrack);
                if (isInitialEngage) {
                    SKSE::log::info("SpatialAudioPlayer: speaking stance RELEASED (actor=0x{:08X}, reason=in_combat)", actorFormId);
                }
                return;
            }
            const auto aPos = actor->GetPosition();
            const auto pPos = player->GetPosition();
            const float dx = pPos.x - aPos.x;
            const float dy = pPos.y - aPos.y;
            if ((dx * dx + dy * dy) > 1.0f) {
                const float yaw = std::atan2(dx, dy);
                actor->SetHeading(yaw);
            }
            actor->StopMoving(0.0f);
            rt.boolBits.set(RE::Actor::BOOL_BITS::kHeadingFixed);
            rt.boolBits.set(RE::Actor::BOOL_BITS::kShouldRotateToTrack);
            if (auto* proc = rt.currentProcess) {
                RE::NiPoint3 headPos{pPos.x, pPos.y, pPos.z + 115.0f};
                proc->SetHeadtrackTarget(actor, headPos);
            }
            if (isInitialEngage) {
                SKSE::log::info("SpatialAudioPlayer: speaking stance ENGAGED (actor=0x{:08X})", actorFormId);
            }
        } else {
            rt.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
            rt.boolBits.reset(RE::Actor::BOOL_BITS::kShouldRotateToTrack);
            if (!actor->IsInCombat()) {
                actor->EvaluatePackage(false, false);
            }
            SKSE::log::info("SpatialAudioPlayer: speaking stance RELEASED (actor=0x{:08X})", actorFormId);
        }
    }

    void ScheduleSpeakingStance(RE::FormID actorFormId, bool engage, bool isInitialEngage) {
        if (actorFormId == 0) return;
        if (auto* taskIfc = SKSE::GetTaskInterface()) {
            taskIfc->AddTask([actorFormId, engage, isInitialEngage]() {
                ApplySpeakingStanceOnMainThread(actorFormId, engage, isInitialEngage);
            });
        }
    }
}

SpatialAudioPlayer* SpatialAudioPlayer::GetSingleton() {
    static SpatialAudioPlayer instance;
    return &instance;
}

SpatialAudioPlayer::~SpatialAudioPlayer() {
    Shutdown();
}

SpatialAudioPlayer::SpatialSnapshot SpatialAudioPlayer::CaptureSpatialSnapshotOnMainThread(RE::FormID actorFormId) {
    SpatialSnapshot snap{};
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (player) {
        const auto pPos = player->GetPosition();
        snap.listenerPos = {pPos.x, pPos.y, pPos.z};
        // Player yaw angle (radians): 0 = North (+Y), clockwise around Z.
        const float yaw = player->GetAngleZ();
        snap.listenerFront = {std::sin(yaw), std::cos(yaw), 0.0f};
        snap.listenerTop = {0.0f, 0.0f, 1.0f};
    }
    if (auto* cam = RE::PlayerCamera::GetSingleton(); cam && cam->cameraRoot) {
        const auto& world = cam->cameraRoot->world;
        snap.listenerPos = {world.translate.x, world.translate.y, world.translate.z};
        // NiMatrix3 column 1 is camera forward in Skyrim's coordinate frame.
        snap.listenerFront = {world.rotate.entry[0][1], world.rotate.entry[1][1], world.rotate.entry[2][1]};
        snap.listenerTop = {world.rotate.entry[0][2], world.rotate.entry[1][2], world.rotate.entry[2][2]};
    }

    if (auto* actor = ResolveActorOnMainThread(actorFormId)) {
        const auto aPos = actor->GetPosition();
        snap.emitterPos = {aPos.x, aPos.y, aPos.z + 110.0f}; // ~head height
        snap.hasEmitter = true;
    }
    return snap;
}

void SpatialAudioPlayer::EnsureWorkerStarted() {
    bool expected = false;
    if (running_.compare_exchange_strong(expected, true)) {
        workerThread_ = std::thread(&SpatialAudioPlayer::WorkerLoop, this);
    }
}

bool SpatialAudioPlayer::PlayWavForActor(RE::FormID actorFormId, const std::string& wavPath, bool spatial3d, bool priority, const std::string& subtitleText) {
    if (wavPath.empty()) {
        return false;
    }
    EnsureWorkerStarted();

    PlaybackRequest req{};
    req.actorFormId = actorFormId;
    req.wavPath = wavPath;
    req.subtitleText = subtitleText;
    req.spatial3d = spatial3d;
    req.priority = priority;
    req.initialSnapshot = CaptureSpatialSnapshotOnMainThread(actorFormId);

    constexpr size_t kMaxQueuedVoices = 4;
    size_t qLen = 0;
    {
        std::lock_guard<std::mutex> lock(queueMutex_);
        if (priority) {
            // M35-1 (journal#648): Drop stale queued non-priority ambient lines so 1-on-1 player
            // dialogue plays immediately next (never overlapping, never lagging behind ambient chatter).
            pendingQueue_.erase(
                std::remove_if(pendingQueue_.begin(), pendingQueue_.end(),
                    [](const PlaybackRequest& r) { return !r.priority; }),
                pendingQueue_.end());
        }
        while (pendingQueue_.size() >= kMaxQueuedVoices) {
            auto it = std::find_if(pendingQueue_.begin(), pendingQueue_.end(),
                [](const PlaybackRequest& r) { return !r.priority; });
            if (it != pendingQueue_.end()) {
                pendingQueue_.erase(it);
            } else {
                pendingQueue_.pop_front();
            }
        }
        pendingQueue_.push_back(std::move(req));
        qLen = pendingQueue_.size();
    }
    SKSE::log::info("SpatialAudioPlayer: queued '{}' (actor=0x{:08X}, priority={}, queue_len={})",
        wavPath, actorFormId, priority, qLen);
    return true;
}

bool SpatialAudioPlayer::BeginStream(const std::string& streamId, RE::FormID actorFormId, uint32_t sampleRate, bool spatial3d, bool priority, const std::string& subtitleText) {
    if (streamId.empty()) {
        return false;
    }
    EnsureWorkerStarted();

    auto st = std::make_shared<PendingStream>();
    st->streamId = streamId;
    st->actorFormId = actorFormId;
    st->sampleRate = (sampleRate >= 8000 && sampleRate <= 48000) ? sampleRate : 24000;
    st->subtitleText = subtitleText;
    st->spatial3d = spatial3d;
    st->priority = priority;
    st->initialSnapshot = CaptureSpatialSnapshotOnMainThread(actorFormId);

    {
        std::lock_guard<std::mutex> lock(queueMutex_);
        if (priority) {
            pendingQueue_.clear();
            for (auto& old : pendingStreams_) {
                old->eof = true;
            }
        }
        pendingStreams_.push_back(std::move(st));
    }
    SKSE::log::info("SpatialAudioPlayer: stream queued '{}' (actor=0x{:08X}, rate={}, priority={})",
        streamId, actorFormId, sampleRate, priority);
    return true;
}

bool SpatialAudioPlayer::PushStreamChunk(const std::string& streamId, std::vector<uint8_t> pcmBytes) {
    if (streamId.empty() || pcmBytes.empty()) {
        return false;
    }
    std::lock_guard<std::mutex> lock(queueMutex_);
    for (auto& st : pendingStreams_) {
        if (st->streamId == streamId) {
            st->chunks.push_back(std::move(pcmBytes));
            return true;
        }
    }
    return false;
}

void SpatialAudioPlayer::EndStream(const std::string& streamId, const std::string& finalSubtitle) {
    if (streamId.empty()) {
        return;
    }
    std::lock_guard<std::mutex> lock(queueMutex_);
    for (auto& st : pendingStreams_) {
        if (st->streamId == streamId) {
            if (!finalSubtitle.empty()) {
                st->subtitleText = finalSubtitle;
            }
            st->eof = true;
            return;
        }
    }
}

void SpatialAudioPlayer::Shutdown() {
    if (running_.exchange(false)) {
        if (workerThread_.joinable()) {
            workerThread_.join();
        }
    }
}

void SpatialAudioPlayer::WorkerLoop() {
    const HRESULT comHr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    const bool comOwned = SUCCEEDED(comHr);

    IXAudio2* xaudio = nullptr;
    IXAudio2MasteringVoice* mastering = nullptr;
    if (FAILED(XAudio2Create(&xaudio, 0, XAUDIO2_DEFAULT_PROCESSOR)) || !xaudio) {
        SKSE::log::error("SpatialAudioPlayer: XAudio2Create failed");
        if (comOwned) CoUninitialize();
        return;
    }
    if (FAILED(xaudio->CreateMasteringVoice(&mastering)) || !mastering) {
        SKSE::log::error("SpatialAudioPlayer: CreateMasteringVoice failed");
        xaudio->Release();
        if (comOwned) CoUninitialize();
        return;
    }

    XAUDIO2_VOICE_DETAILS masterDetails{};
    mastering->GetVoiceDetails(&masterDetails);
    const uint32_t dstChannels = std::max<uint32_t>(1, masterDetails.InputChannels);
    DWORD channelMask = 0;
    mastering->GetChannelMask(&channelMask);
    if (channelMask == 0) {
        channelMask = SPEAKER_STEREO;
    }

    X3DAUDIO_HANDLE x3dHandle{};
    const bool x3dReady = SUCCEEDED(X3DAudioInitialize(channelMask, X3DAUDIO_SPEED_OF_SOUND, x3dHandle));
    SKSE::log::info("SpatialAudioPlayer: initialized XAudio2 ({}ch, x3d={})", dstChannels, x3dReady);

    std::vector<std::unique_ptr<ActiveVoice>> activeVoices;
    std::vector<float> matrixBuf(dstChannels * 2, 1.0f);

    while (running_.load()) {
        // 0. M39-3 (journal#726): Live chunked streaming voices take immediate priority.
        {
            std::shared_ptr<PendingStream> nextStream;
            {
                std::lock_guard<std::mutex> lock(queueMutex_);
                for (auto& st : pendingStreams_) {
                    if (!st->started) {
                        nextStream = st;
                        break;
                    }
                }
            }
            if (nextStream && (nextStream->priority || activeVoices.empty())) {
                if (nextStream->priority && !activeVoices.empty()) {
                    // Preempt any stale ambient/previous voice immediately!
                    for (auto& old : activeVoices) {
                        if (old->stanceEngaged) {
                            ScheduleSpeakingStance(old->actorFormId, false, false);
                            old->stanceEngaged = false;
                        }
                        if (old->subtitleActive) {
                            ScheduleSubtitle(old->actorFormId, {}, false);
                            old->subtitleActive = false;
                        }
                        ScheduleLipSyncReset(old->actorFormId);
                        if (old->voice) {
                            old->voice->Stop(0);
                            old->voice->FlushSourceBuffers();
                            old->voice->DestroyVoice();
                        }
                    }
                    activeVoices.clear();
                }
                WAVEFORMATEX fmt{};
                fmt.wFormatTag = WAVE_FORMAT_PCM;
                fmt.nChannels = 1;
                fmt.nSamplesPerSec = nextStream->sampleRate;
                fmt.wBitsPerSample = 16;
                fmt.nBlockAlign = 2;
                fmt.nAvgBytesPerSec = nextStream->sampleRate * 2;
                fmt.cbSize = 0;

                IXAudio2SourceVoice* srcVoice = nullptr;
                if (SUCCEEDED(xaudio->CreateSourceVoice(&srcVoice, &fmt)) && srcVoice) {
                    auto av = std::make_unique<ActiveVoice>();
                    av->voice = srcVoice;
                    av->isStream = true;
                    av->streamId = nextStream->streamId;
                    av->subtitleText = nextStream->subtitleText;
                    av->sampleRate = nextStream->sampleRate;
                    av->bitsPerSample = 16;
                    av->srcChannels = 1;
                    av->actorFormId = nextStream->actorFormId;
                    av->spatial3d = nextStream->spatial3d;
                    av->lastStreamActivity = std::chrono::steady_clock::now();
                    *av->snapshot = nextStream->initialSnapshot;

                    float initDist = 0.0f, initPan = 0.0f;
                    if (av->spatial3d) {
                        ApplySpatialMix(srcVoice, mastering, 1, dstChannels,
                            *av->snapshot, matrixBuf, &initDist, &initPan);
                    }
                    if (SUCCEEDED(srcVoice->Start(0))) {
                        {
                            std::lock_guard<std::mutex> lock(queueMutex_);
                            nextStream->started = true;
                        }
                        SKSE::log::info("SpatialAudioPlayer: stream started '{}' (actor=0x{:08X}, rate={}, dist={:.1f}m, pan={:.2f})",
                            av->streamId, av->actorFormId, nextStream->sampleRate, initDist, initPan);
                        if (av->actorFormId != 0) {
                            av->stanceEngaged = true;
                            av->lastStanceRefresh = std::chrono::steady_clock::now();
                            ScheduleSpeakingStance(av->actorFormId, true, true);
                            if (!av->subtitleText.empty()) {
                                av->subtitleActive = true;
                                ScheduleSubtitle(av->actorFormId, av->subtitleText, true);
                            }
                        }
                        activeVoices.push_back(std::move(av));
                    } else {
                        srcVoice->DestroyVoice();
                    }
                }
            }
        }

        // 0b. Feed any newly arrived PCM chunks into active streaming voice(s).
        for (auto& av : activeVoices) {
            if (!av->isStream) continue;
            std::deque<std::vector<uint8_t>> toSubmit;
            bool eofNow = false;
            bool isFirstChunk = false;
            std::string lateSubtitle;
            {
                std::lock_guard<std::mutex> lock(queueMutex_);
                for (auto& st : pendingStreams_) {
                    if (st->streamId == av->streamId) {
                        while (!st->chunks.empty()) {
                            toSubmit.push_back(std::move(st->chunks.front()));
                            st->chunks.pop_front();
                            st->chunksSubmitted++;
                            if (!st->loggedFirstChunk) {
                                st->loggedFirstChunk = true;
                                isFirstChunk = true;
                            }
                        }
                        if (!st->subtitleShown && !st->subtitleText.empty()) {
                            st->subtitleShown = true;
                            lateSubtitle = st->subtitleText;
                        }
                        eofNow = st->eof;
                        break;
                    }
                }
            }
            if (!lateSubtitle.empty() && av->actorFormId != 0) {
                av->subtitleText = lateSubtitle;
                av->subtitleActive = true;
                ScheduleSubtitle(av->actorFormId, av->subtitleText, true);
            }
            for (auto& pcm : toSubmit) {
                av->latestStreamRms = ComputePcm16Rms(pcm.data(), pcm.size());
                av->streamBuffers.push_back(std::move(pcm));
                auto& stored = av->streamBuffers.back();
                XAUDIO2_BUFFER buf{};
                buf.AudioBytes = static_cast<UINT32>(stored.size());
                buf.pAudioData = stored.data();
                buf.Flags = 0;
                if (SUCCEEDED(av->voice->SubmitSourceBuffer(&buf))) {
                    av->lastStreamActivity = std::chrono::steady_clock::now();
                }
            }
            if (isFirstChunk) {
                SKSE::log::info("SpatialAudioPlayer: stream first chunk submitted '{}' (actor=0x{:08X})",
                    av->streamId, av->actorFormId);
            }
            if (eofNow) {
                av->streamEof = true;
            }
        }

        // 1. M35-1 (journal#648): Strictly serialized FIFO playback — only dequeue & start the
        //    next WAV voice when NO voice is currently playing (max 1 speaking NPC at a time).
        if (activeVoices.empty()) {
            PlaybackRequest req{};
            bool hasNext = false;
            {
                std::lock_guard<std::mutex> lock(queueMutex_);
                if (!pendingQueue_.empty()) {
                    req = std::move(pendingQueue_.front());
                    pendingQueue_.pop_front();
                    hasNext = true;
                }
            }
            if (hasNext) {
                ParsedWav wav{};
                if (!ParsePcmWavFile(req.wavPath, wav)) {
                    SKSE::log::warn("SpatialAudioPlayer: failed to parse WAV '{}'", req.wavPath);
                } else {
                    IXAudio2SourceVoice* srcVoice = nullptr;
                    if (FAILED(xaudio->CreateSourceVoice(&srcVoice, &wav.format)) || !srcVoice) {
                        SKSE::log::warn("SpatialAudioPlayer: CreateSourceVoice failed for '{}'", req.wavPath);
                    } else {
                        auto av = std::make_unique<ActiveVoice>();
                        av->voice = srcVoice;
                        av->pcmData = std::move(wav.pcmData);
                        av->subtitleText = req.subtitleText;
                        av->sampleRate = wav.format.nSamplesPerSec;
                        av->bitsPerSample = wav.format.wBitsPerSample;
                        av->srcChannels = wav.format.nChannels;
                        av->actorFormId = req.actorFormId;
                        av->spatial3d = req.spatial3d;
                        *av->snapshot = req.initialSnapshot;

                        XAUDIO2_BUFFER buf{};
                        buf.AudioBytes = static_cast<UINT32>(av->pcmData.size());
                        buf.pAudioData = av->pcmData.data();
                        buf.Flags = XAUDIO2_END_OF_STREAM;

                        // Apply initial 3D spatial mix BEFORE starting playback so the first frame is already spatialized (journal#660).
                        float initDist = 0.0f, initPan = 0.0f;
                        if (av->spatial3d) {
                            ApplySpatialMix(srcVoice, mastering, av->srcChannels, dstChannels,
                                *av->snapshot, matrixBuf, &initDist, &initPan);
                        }

                        if (FAILED(srcVoice->SubmitSourceBuffer(&buf)) || FAILED(srcVoice->Start(0))) {
                            srcVoice->DestroyVoice();
                        } else {
                            SKSE::log::info("SpatialAudioPlayer: playing '{}' (actor=0x{:08X}, priority={}, hasEmitter={}, dist={:.1f}m, pan={:.2f})",
                                req.wavPath, req.actorFormId, req.priority, av->snapshot->hasEmitter, initDist, initPan);
                            if (av->actorFormId != 0) {
                                av->stanceEngaged = true;
                                av->lastStanceRefresh = std::chrono::steady_clock::now();
                                ScheduleSpeakingStance(av->actorFormId, true, true);
                                if (!av->subtitleText.empty()) {
                                    av->subtitleActive = true;
                                    ScheduleSubtitle(av->actorFormId, av->subtitleText, true);
                                }
                            }
                            activeVoices.push_back(std::move(av));
                        }
                    }
                }
            }
        }

        // 2. Update 3D spatialization for active voices & reap completed voices.
        for (auto it = activeVoices.begin(); it != activeVoices.end();) {
            auto& av = *it;
            XAUDIO2_VOICE_STATE state{};
            av->voice->GetState(&state);
            const bool streamTimedOut = av->isStream &&
                (std::chrono::steady_clock::now() - av->lastStreamActivity > std::chrono::seconds(12));
            const bool shouldReap = av->isStream
                ? ((av->streamEof && state.BuffersQueued == 0) || streamTimedOut)
                : (state.BuffersQueued == 0);
            if (shouldReap) {
                if (av->stanceEngaged) {
                    ScheduleSpeakingStance(av->actorFormId, false, false);
                    av->stanceEngaged = false;
                }
                if (av->subtitleActive) {
                    ScheduleSubtitle(av->actorFormId, {}, false);
                    av->subtitleActive = false;
                }
                ScheduleLipSyncReset(av->actorFormId);
                if (av->isStream) {
                    SKSE::log::info("SpatialAudioPlayer: stream finished '{}' (chunks={}, timed_out={})",
                        av->streamId, av->streamBuffers.size(), streamTimedOut);
                    std::lock_guard<std::mutex> lock(queueMutex_);
                    pendingStreams_.erase(
                        std::remove_if(pendingStreams_.begin(), pendingStreams_.end(),
                            [&](const std::shared_ptr<PendingStream>& s) { return s->streamId == av->streamId; }),
                        pendingStreams_.end());
                }
                av->voice->Stop(0);
                av->voice->DestroyVoice();
                it = activeVoices.erase(it);
                continue;
            }

            // Schedule a lightweight main-thread coordinate refresh (never dereferencing RE::Actor off-thread).
            if (av->spatial3d && av->actorFormId != 0 && !av->refreshInFlight->exchange(true)) {
                if (auto* taskIfc = SKSE::GetTaskInterface()) {
                    const RE::FormID fid = av->actorFormId;
                    auto snapPtr = av->snapshot;
                    auto mtxPtr = av->snapMutex;
                    auto flagPtr = av->refreshInFlight;
                    taskIfc->AddTask([fid, snapPtr, mtxPtr, flagPtr]() {
                        auto updated = CaptureSpatialSnapshotOnMainThread(fid);
                        {
                            std::lock_guard<std::mutex> lk(*mtxPtr);
                            *snapPtr = updated;
                        }
                        flagPtr->store(false);
                    });
                } else {
                    av->refreshInFlight->store(false);
                }
            }

            // M40-2 (journal#720, #742): ~30Hz audio-driven lip-sync mouth animation from live PCM RMS.
            if (av->actorFormId != 0) {
                const auto now = std::chrono::steady_clock::now();
                if (now - av->lastLipSyncTick >= std::chrono::milliseconds(33)) {
                    av->lastLipSyncTick = now;
                    av->lipSyncTick++;
                    float amp = 0.0f;
                    if (av->isStream) {
                        amp = av->latestStreamRms;
                        av->latestStreamRms *= 0.86f; // smooth decay between chunks
                    } else if (av->bitsPerSample == 16 && !av->pcmData.empty()) {
                        const size_t bytesPerFrame = static_cast<size_t>(av->srcChannels) * 2;
                        const size_t cursorByte = static_cast<size_t>(state.SamplesPlayed) * bytesPerFrame;
                        const size_t windowBytes = static_cast<size_t>(av->sampleRate / 25) * bytesPerFrame; // 40ms window
                        if (cursorByte < av->pcmData.size()) {
                            const size_t avail = (std::min)(windowBytes, av->pcmData.size() - cursorByte);
                            amp = ComputePcm16Rms(av->pcmData.data() + cursorByte, avail);
                        }
                    }
                    ScheduleLipSync(av->actorFormId, amp, av->lipSyncTick);
                }
            }

            if (av->stanceEngaged && av->actorFormId != 0) {
                const auto now = std::chrono::steady_clock::now();
                if (now - av->lastStanceRefresh >= std::chrono::milliseconds(120)) {
                    av->lastStanceRefresh = now;
                    ScheduleSpeakingStance(av->actorFormId, true, false);
                }
            }

            if (av->spatial3d) {
                SpatialSnapshot snap{};
                {
                    std::lock_guard<std::mutex> lk(*av->snapMutex);
                    snap = *av->snapshot;
                }
                ApplySpatialMix(av->voice, mastering, av->srcChannels, dstChannels, snap, matrixBuf);
            }

            ++it;
        }

        std::this_thread::sleep_for(std::chrono::milliseconds(15));
    }

    for (auto& av : activeVoices) {
        if (av->stanceEngaged) {
            ScheduleSpeakingStance(av->actorFormId, false, false);
            av->stanceEngaged = false;
        }
        if (av->subtitleActive) {
            ScheduleSubtitle(av->actorFormId, {}, false);
            av->subtitleActive = false;
        }
        ScheduleLipSyncReset(av->actorFormId);
        if (av->voice) {
            av->voice->Stop(0);
            av->voice->DestroyVoice();
        }
    }
    activeVoices.clear();
    mastering->DestroyVoice();
    xaudio->Release();
    if (comOwned) {
        CoUninitialize();
    }
}
