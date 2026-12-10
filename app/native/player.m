#import "unimusic_app.h"

#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <MediaPlayer/MediaPlayer.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>

#import "sapling_bridge.h"

static const void *const kItemStatusContext = (const void *)&kItemStatusContext;

static NSString *SafeUTF8String(const char *str) {
  if (str == NULL) {
    return @"";
  }
  NSString *ns = [NSString stringWithUTF8String:str];
  return ns != nil ? ns : @"";
}

static double ValidSeconds(CMTime time) {
  if (CMTIME_IS_INDEFINITE(time) || CMTIME_IS_INVALID(time)) {
    return 0.0;
  }
  double secs = CMTimeGetSeconds(time);
  return (isfinite(secs) && secs > 0.0) ? secs : 0.0;
}

@interface UniPlayerController : NSObject
@property(nonatomic, strong) AVPlayer *player;
@property(nonatomic, strong) AVPlayerItem *currentItem;
@property(nonatomic, strong) id timeObserver;
@property(nonatomic, assign) uint64_t handler;
@property(nonatomic, assign) BOOL remoteInstalled;
@property(nonatomic, copy) NSString *artworkURL;
@property(nonatomic, strong) MPMediaItemArtwork *artworkObj;
@property(nonatomic, assign) float volume;
@property(nonatomic, assign) int64_t lastTickPosMs;
@property(nonatomic, assign) int64_t lastTickDurMs;
@end

@implementation UniPlayerController

+ (instancetype)shared {
  static UniPlayerController *gSharedController = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    gSharedController = [[UniPlayerController alloc] init];
  });
  return gSharedController;
}

- (instancetype)init {
  self = [super init];
  if (self != nil) {
    _volume = 1.0F;
    _lastTickPosMs = -1;
    _lastTickDurMs = -1;
  }
  return self;
}

- (void)dealloc {
  [self detachCurrentItem];
  if (_player != nil && _timeObserver != nil) {
    [_player removeTimeObserver:_timeObserver];
    _timeObserver = nil;
  }
}

- (void)postJSON:(NSDictionary *)dict {
  if (self.handler == 0) {
    return;
  }
  NSError *err = nil;
  NSData *data = [NSJSONSerialization dataWithJSONObject:dict options:0 error:&err];
  if (data == nil || err != nil) {
    return;
  }
  NSString *str = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
  SPLPostEvent(self.handler, str.UTF8String);
}

- (void)detachCurrentItem {
  if (self.currentItem == nil) {
    return;
  }
  [self.currentItem removeObserver:self forKeyPath:@"status" context:(void *)kItemStatusContext];
  NSNotificationCenter *center = [NSNotificationCenter defaultCenter];
  [center removeObserver:self
                    name:AVPlayerItemDidPlayToEndTimeNotification
                  object:self.currentItem];
  [center removeObserver:self
                    name:AVPlayerItemFailedToPlayToEndTimeNotification
                  object:self.currentItem];
  self.currentItem = nil;
  self.lastTickPosMs = -1;
  self.lastTickDurMs = -1;
}

- (void)observeValueForKeyPath:(NSString *)keyPath
                      ofObject:(id)object
                        change:(NSDictionary *)change
                       context:(void *)context {
  (void)keyPath;
  (void)change;
  if (context != kItemStatusContext || object != self.currentItem) {
    return;
  }
  AVPlayerItem *item = (AVPlayerItem *)object;
  if (item.status == AVPlayerItemStatusReadyToPlay) {
    [self postJSON:@{@"kind" : @"ready", @"duration" : @(ValidSeconds(item.duration))}];
  } else if (item.status == AVPlayerItemStatusFailed) {
    NSString *desc = item.error.localizedDescription;
    [self postJSON:@{@"kind" : @"failed", @"message" : (desc != nil ? desc : @"Playback failed")}];
  }
}

- (void)onItemEnded:(NSNotification *)note {
  if (note.object == self.currentItem) {
    [self postJSON:@{@"kind" : @"ended"}];
  }
}

- (void)onItemFailed:(NSNotification *)note {
  if (note.object != self.currentItem) {
    return;
  }
  NSError *err = note.userInfo[AVPlayerItemFailedToPlayToEndTimeErrorKey];
  NSString *desc = err.localizedDescription;
  [self postJSON:@{@"kind" : @"failed", @"message" : (desc != nil ? desc : @"Playback error")}];
}

- (void)installRemoteCommands {
  if (self.remoteInstalled) {
    return;
  }
  self.remoteInstalled = YES;
  __weak UniPlayerController *weakSelf = self;
  MPRemoteCommandCenter *cc = [MPRemoteCommandCenter sharedCommandCenter];

  [cc.playCommand setEnabled:YES];
  [cc.playCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *ev) {
    (void)ev;
    [weakSelf postJSON:@{@"kind" : @"cmd", @"action" : @"play"}];
    return MPRemoteCommandHandlerStatusSuccess;
  }];

  [cc.pauseCommand setEnabled:YES];
  [cc.pauseCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *ev) {
    (void)ev;
    [weakSelf postJSON:@{@"kind" : @"cmd", @"action" : @"pause"}];
    return MPRemoteCommandHandlerStatusSuccess;
  }];

  [cc.togglePlayPauseCommand setEnabled:YES];
  [cc.togglePlayPauseCommand
      addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *ev) {
        (void)ev;
        [weakSelf postJSON:@{@"kind" : @"cmd", @"action" : @"toggle"}];
        return MPRemoteCommandHandlerStatusSuccess;
      }];

  [cc.nextTrackCommand setEnabled:YES];
  [cc.nextTrackCommand
      addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *ev) {
        (void)ev;
        [weakSelf postJSON:@{@"kind" : @"cmd", @"action" : @"next"}];
        return MPRemoteCommandHandlerStatusSuccess;
      }];

  [cc.previousTrackCommand setEnabled:YES];
  [cc.previousTrackCommand
      addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *ev) {
        (void)ev;
        [weakSelf postJSON:@{@"kind" : @"cmd", @"action" : @"prev"}];
        return MPRemoteCommandHandlerStatusSuccess;
      }];

  [cc.changePlaybackPositionCommand setEnabled:YES];
  [cc.changePlaybackPositionCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(
                                        MPRemoteCommandEvent *ev) {
    MPChangePlaybackPositionCommandEvent *pos = (MPChangePlaybackPositionCommandEvent *)ev;
    [weakSelf postJSON:@{@"kind" : @"cmd", @"action" : @"seek", @"position" : @(pos.positionTime)}];
    return MPRemoteCommandHandlerStatusSuccess;
  }];
}

- (void)setupWithHandler:(uint64_t)handler {
  self.handler = handler;
  if (self.player == nil) {
    self.player = [[AVPlayer alloc] init];
    self.player.volume = self.volume;
    self.player.automaticallyWaitsToMinimizeStalling = YES;
    CMTime interval = CMTimeMakeWithSeconds(0.10, NSEC_PER_SEC);
    __weak UniPlayerController *weakSelf = self;
    self.timeObserver = [self.player
        addPeriodicTimeObserverForInterval:interval
                                     queue:dispatch_get_main_queue()
                                usingBlock:^(CMTime time) {
                                  UniPlayerController *strongSelf = weakSelf;
                                  if (strongSelf == nil || strongSelf.player.currentItem == nil ||
                                      strongSelf.player.rate <= 0.0F || strongSelf.handler == 0) {
                                    return;
                                  }
                                  double pos = ValidSeconds(time);
                                  double dur = ValidSeconds(strongSelf.player.currentItem.duration);
                                  int64_t posMs = (int64_t)llround(pos * 1000.0);
                                  int64_t durMs = (int64_t)llround(dur * 1000.0);
                                  if (posMs == strongSelf.lastTickPosMs &&
                                      durMs == strongSelf.lastTickDurMs) {
                                    return;
                                  }
                                  strongSelf.lastTickPosMs = posMs;
                                  strongSelf.lastTickDurMs = durMs;
                                  char buf[128];
                                  snprintf(
                                      buf, sizeof(buf),
                                      "{\"kind\":\"tick\",\"position\":%.3f,\"duration\":%.3f}",
                                      pos, dur);
                                  SPLPostEvent(strongSelf.handler, buf);
                                }];
  }
  [self installRemoteCommands];
}

- (void)applyArtwork:(NSImage *)image forURL:(NSString *)artURL {
  if (![self.artworkURL isEqualToString:artURL]) {
    return;
  }
  MPMediaItemArtwork *loaded =
      [[MPMediaItemArtwork alloc] initWithBoundsSize:image.size
                                      requestHandler:^NSImage *(CGSize sz) {
                                        (void)sz;
                                        return image;
                                      }];
  self.artworkObj = loaded;
  NSMutableDictionary *cur = [[MPNowPlayingInfoCenter defaultCenter].nowPlayingInfo mutableCopy];
  if (cur != nil) {
    cur[MPMediaItemPropertyArtwork] = loaded;
    [MPNowPlayingInfoCenter defaultCenter].nowPlayingInfo = cur;
  }
}

@end

static NSURL *ParseMediaURL(NSString *urlStr) {
  if ([urlStr hasPrefix:@"/"]) {
    return [NSURL fileURLWithPath:urlStr];
  }
  if ([urlStr hasPrefix:@"file://"]) {
    NSURL *parsed = [NSURL URLWithString:urlStr];
    if (parsed != nil) {
      return parsed;
    }
    return [NSURL fileURLWithPath:[urlStr substringFromIndex:7]];
  }
  return [NSURL URLWithString:urlStr];
}

static void ApplyNowPlayingDict(NSString *title, NSString *artist, NSString *album, double duration,
                                double elapsed, BOOL playing, MPMediaItemArtwork *artwork) {
  NSMutableDictionary *info = [[NSMutableDictionary alloc] init];
  info[MPMediaItemPropertyMediaType] = @(MPMediaTypeMusic);
  info[MPMediaItemPropertyTitle] = title;
  if (artist.length > 0) {
    info[MPMediaItemPropertyArtist] = artist;
  }
  if (album.length > 0) {
    info[MPMediaItemPropertyAlbumTitle] = album;
  }
  if (duration > 0.0) {
    info[MPMediaItemPropertyPlaybackDuration] = @(duration);
  }
  info[MPNowPlayingInfoPropertyElapsedPlaybackTime] = @(elapsed > 0.0 ? elapsed : 0.0);
  info[MPNowPlayingInfoPropertyPlaybackRate] = @(playing ? 1.0 : 0.0);
  if (artwork != nil) {
    info[MPMediaItemPropertyArtwork] = artwork;
  }

  MPNowPlayingInfoCenter *center = [MPNowPlayingInfoCenter defaultCenter];
  center.nowPlayingInfo = info;
  center.playbackState =
      playing ? MPNowPlayingPlaybackStatePlaying : MPNowPlayingPlaybackStatePaused;
}

void UNIPlayerSetup(uint64_t handler) { [[UniPlayerController shared] setupWithHandler:handler]; }

void UNIPlayerPlayURL(const char *url, const char *headersJson, const char *userAgent) {
  UniPlayerController *ctrl = [UniPlayerController shared];
  NSString *urlStr = SafeUTF8String(url);
  NSURL *nsurl = ParseMediaURL(urlStr);
  if (nsurl == nil) {
    [ctrl postJSON:@{@"kind" : @"failed", @"message" : @"Invalid media URL"}];
    return;
  }

  NSMutableDictionary *headers = [[NSMutableDictionary alloc] init];
  if (headersJson != NULL && headersJson[0] != '\0') {
    NSData *data = [SafeUTF8String(headersJson) dataUsingEncoding:NSUTF8StringEncoding];
    if (data != nil) {
      id parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
      if ([parsed isKindOfClass:[NSDictionary class]]) {
        [headers addEntriesFromDictionary:(NSDictionary *)parsed];
      }
    }
  }
  if (userAgent != NULL && userAgent[0] != '\0') {
    headers[@"User-Agent"] = SafeUTF8String(userAgent);
  }

  NSDictionary *opts =
      (!nsurl.isFileURL && headers.count > 0) ? @{@"AVURLAssetHTTPHeaderFieldsKey" : headers} : nil;
  AVURLAsset *asset = [AVURLAsset URLAssetWithURL:nsurl options:opts];
  AVPlayerItem *item = [AVPlayerItem playerItemWithAsset:asset];

  [ctrl detachCurrentItem];
  ctrl.currentItem = item;
  [item addObserver:ctrl
         forKeyPath:@"status"
            options:NSKeyValueObservingOptionNew
            context:(void *)kItemStatusContext];
  NSNotificationCenter *center = [NSNotificationCenter defaultCenter];
  [center addObserver:ctrl
             selector:@selector(onItemEnded:)
                 name:AVPlayerItemDidPlayToEndTimeNotification
               object:item];
  [center addObserver:ctrl
             selector:@selector(onItemFailed:)
                 name:AVPlayerItemFailedToPlayToEndTimeNotification
               object:item];

  ctrl.player.volume = ctrl.volume;
  [ctrl.player replaceCurrentItemWithPlayerItem:item];
  [ctrl.player play];
}

void UNIPlayerSetPaused(bool paused) {
  UniPlayerController *ctrl = [UniPlayerController shared];
  if (paused) {
    [ctrl.player pause];
  } else {
    [ctrl.player play];
  }
}

void UNIPlayerStop(void) {
  UniPlayerController *ctrl = [UniPlayerController shared];
  [ctrl.player pause];
  [ctrl detachCurrentItem];
  [ctrl.player replaceCurrentItemWithPlayerItem:nil];
}

void UNIPlayerSeek(double seconds) {
  CMTime target = CMTimeMakeWithSeconds(seconds > 0.0 ? seconds : 0.0, 600);
  [[UniPlayerController shared].player seekToTime:target];
}

void UNIPlayerSetVolume(double volume) {
  double clamped = fmin(fmax(volume, 0.0), 1.0);
  UniPlayerController *ctrl = [UniPlayerController shared];
  ctrl.volume = (float)clamped;
  if (ctrl.player != nil) {
    ctrl.player.volume = ctrl.volume;
  }
}

void UNIPlayerSetNowPlaying(const char *title, const char *artist, const char *album,
                            double duration, double elapsed, bool playing, const char *artworkURL) {
  UniPlayerController *ctrl = [UniPlayerController shared];
  NSString *titleStr = SafeUTF8String(title);
  NSString *artistStr = SafeUTF8String(artist);
  NSString *albumStr = SafeUTF8String(album);
  NSString *artURL = SafeUTF8String(artworkURL);

  if (titleStr.length == 0) {
    MPNowPlayingInfoCenter *center = [MPNowPlayingInfoCenter defaultCenter];
    center.nowPlayingInfo = nil;
    center.playbackState = MPNowPlayingPlaybackStateStopped;
    ctrl.artworkURL = nil;
    ctrl.artworkObj = nil;
    return;
  }

  MPMediaItemArtwork *art = [artURL isEqualToString:ctrl.artworkURL] ? ctrl.artworkObj : nil;
  ApplyNowPlayingDict(titleStr, artistStr, albumStr, duration, elapsed, playing ? YES : NO, art);

  if (artURL.length == 0 || [artURL isEqualToString:ctrl.artworkURL]) {
    return;
  }
  ctrl.artworkURL = artURL;
  ctrl.artworkObj = nil;

  NSString *localPath = nil;
  if ([artURL hasPrefix:@"/"]) {
    localPath = artURL;
  } else if ([artURL hasPrefix:@"file://"]) {
    NSURL *fileURL = [NSURL URLWithString:artURL];
    localPath = fileURL != nil ? fileURL.path : [artURL substringFromIndex:7];
  }
  if (localPath.length > 0) {
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
      NSImage *localImg = [[NSImage alloc] initWithContentsOfFile:localPath];
      if (localImg == nil) {
        return;
      }
      dispatch_async(dispatch_get_main_queue(), ^{
        [ctrl applyArtwork:localImg forURL:artURL];
      });
    });
    return;
  }

  NSURL *nsurl = [NSURL URLWithString:artURL];
  if (nsurl == nil) {
    return;
  }
  [[[NSURLSession sharedSession]
        dataTaskWithURL:nsurl
      completionHandler:^(NSData *data, NSURLResponse *resp, NSError *err) {
        (void)resp;
        if (err != nil || data == nil) {
          return;
        }
        NSImage *img = [[NSImage alloc] initWithData:data];
        if (img == nil) {
          return;
        }
        dispatch_async(dispatch_get_main_queue(), ^{
          [ctrl applyArtwork:img forURL:artURL];
        });
      }] resume];
}
