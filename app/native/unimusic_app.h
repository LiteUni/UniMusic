#ifndef APP_NATIVE_UNIMUSIC_APP_H_
#define APP_NATIVE_UNIMUSIC_APP_H_

#include <stdbool.h>
#include <stdint.h>

void UNIPlayerSetup(uint64_t handler);
void UNIPlayerPlayURL(const char *url, const char *headersJson, const char *userAgent);
void UNIPlayerSetPaused(bool paused);
void UNIPlayerStop(void);
void UNIPlayerSeek(double seconds);
void UNIPlayerSetVolume(double volume);
void UNIPlayerSetNowPlaying(const char *title, const char *artist, const char *album,
                            double duration, double elapsed, bool playing, const char *artworkURL);

int64_t UNIStatusLyricViewCreate(void);
void UNIStatusLyricViewUpdate(int64_t handle, int32_t lineIndex, const char *text, double progress);

const char *UNIDataDir(void);
const char *UNIDefaultMusicDir(void);
const char *UNISystemLocale(void);
bool UNILaunchAtLoginGet(void);
bool UNILaunchAtLoginSet(bool enabled);

void UNIScanLocalAudioAsync(const char *pathsNL, const char *cacheDir, uint64_t handler);
void UNIHydrateLocalTracksAsync(const char *pathsNL, const char *cacheDir, uint64_t handler);
void UNIReadLocalLyricAsync(const char *audioPath, uint64_t handler);

#endif  // APP_NATIVE_UNIMUSIC_APP_H_
