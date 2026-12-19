#import "unimusic_app.h"

#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <ImageIO/ImageIO.h>
#import <MediaPlayer/MediaPlayer.h>
#include <fcntl.h>
#include <math.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/stat.h>
#include <unistd.h>

#import "sapling_bridge.h"

static const void *const kItemStatusContext = (const void *)&kItemStatusContext;
static const double kMaxValidSeconds = 86400.0 * 365.0;
static const NSUInteger kMaxArtworkBytes = 16UL * 1024UL * 1024UL;
static const uint64_t kMaxArtworkPixels = 64000000ULL;
static const double kMaxArtworkDim = 16384.0;
static const CGFloat kNowPlayingArtworkMaxPx = 600.0;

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
  if (!isfinite(secs) || secs <= 0.0) {
    return 0.0;
  }
  return secs > kMaxValidSeconds ? kMaxValidSeconds : secs;
}

static BOOL IsHTTPURL(NSURL *url) {
  if (url == nil || url.host.length == 0) {
    return NO;
  }
  NSString *scheme = url.scheme.lowercaseString;
  return [scheme isEqualToString:@"http"] || [scheme isEqualToString:@"https"];
}

static NSImage *DecodeBoundedArtworkSource(CGImageSourceRef src) {
  if (src == NULL || CGImageSourceGetCount(src) == 0) {
    return nil;
  }
  CFDictionaryRef props = CGImageSourceCopyPropertiesAtIndex(src, 0, NULL);
  if (props == NULL) {
    return nil;
  }
  NSDictionary *dict = CFBridgingRelease(props);
  NSNumber *wNum = dict[(id)kCGImagePropertyPixelWidth];
  NSNumber *hNum = dict[(id)kCGImagePropertyPixelHeight];
  if (![wNum isKindOfClass:[NSNumber class]] || ![hNum isKindOfClass:[NSNumber class]]) {
    return nil;
  }
  double w = wNum.doubleValue;
  double h = hNum.doubleValue;
  if (!isfinite(w) || !isfinite(h) || w <= 0.0 || h <= 0.0 || w > kMaxArtworkDim ||
      h > kMaxArtworkDim || ((uint64_t)w * (uint64_t)h) > kMaxArtworkPixels) {
    return nil;
  }
  NSDictionary *opts = @{
    (id)kCGImageSourceCreateThumbnailFromImageAlways : @YES,
    (id)kCGImageSourceCreateThumbnailWithTransform : @YES,
    (id)kCGImageSourceThumbnailMaxPixelSize : @(kNowPlayingArtworkMaxPx),
    (id)kCGImageSourceShouldCacheImmediately : @YES,
  };
  CGImageRef cgImg = CGImageSourceCreateThumbnailAtIndex(src, 0, (__bridge CFDictionaryRef)opts);
  if (cgImg == NULL) {
    return nil;
  }
  NSSize size = NSMakeSize((CGFloat)CGImageGetWidth(cgImg), (CGFloat)CGImageGetHeight(cgImg));
  if (size.width <= 0.0 || size.height <= 0.0) {
    CGImageRelease(cgImg);
    return nil;
  }
  NSImage *img = [[NSImage alloc] initWithCGImage:cgImg size:size];
  CGImageRelease(cgImg);
  return img;
}

static NSImage *DecodeArtworkData(NSData *data) {
  if (data.length == 0) {
    return nil;
  }
  NSDictionary *opts = @{(id)kCGImageSourceShouldCache : @NO};
  CGImageSourceRef src =
      CGImageSourceCreateWithData((__bridge CFDataRef)data, (__bridge CFDictionaryRef)opts);
  if (src == NULL) {
    return nil;
  }
  NSImage *img = DecodeBoundedArtworkSource(src);
  CFRelease(src);
  return img;
}

static NSImage *DecodeArtworkFile(NSString *path) {
  if (path.length == 0) {
    return nil;
  }
  int fd = open(path.fileSystemRepresentation, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
  if (fd < 0) {
    return nil;
  }
  struct stat st;
  BOOL isReg = (fstat(fd, &st) == 0 && S_ISREG(st.st_mode) && st.st_size > 0 &&
                (uint64_t)st.st_size <= kMaxArtworkBytes);
  close(fd);
  if (!isReg) {
    return nil;
  }
  NSURL *url = [NSURL fileURLWithPath:path];
  NSDictionary *opts = @{(id)kCGImageSourceShouldCache : @NO};
  CGImageSourceRef src =
      CGImageSourceCreateWithURL((__bridge CFURLRef)url, (__bridge CFDictionaryRef)opts);
  if (src == NULL) {
    return nil;
  }
  NSImage *img = DecodeBoundedArtworkSource(src);
  CFRelease(src);
  return img;
}

@interface UniArtworkDownloadEntry : NSObject
@property(nonatomic, strong) NSMutableData *buffer;
@property(nonatomic, copy) void (^completion)(NSData *data);
@end

@implementation UniArtworkDownloadEntry
@end

@interface UniArtworkSession : NSObject <NSURLSessionDataDelegate>
@property(nonatomic, strong) NSURLSession *session;
@property(nonatomic, strong) NSOperationQueue *delegateQueue;
@property(nonatomic, strong) NSMutableDictionary<NSNumber *, UniArtworkDownloadEntry *> *entries;
+ (instancetype)shared;
- (NSURLSessionDataTask *)fetchURL:(NSURL *)url completion:(void (^)(NSData *data))completion;
@end

@implementation UniArtworkSession
+ (instancetype)shared {
  static UniArtworkSession *instance = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    instance = [[UniArtworkSession alloc] init];
  });
  return instance;
}

- (instancetype)init {
  self = [super init];
  if (self != nil) {
    _delegateQueue = [[NSOperationQueue alloc] init];
    _delegateQueue.maxConcurrentOperationCount = 1;
    _entries = [[NSMutableDictionary alloc] init];
    NSURLSessionConfiguration *cfg = [NSURLSessionConfiguration defaultSessionConfiguration];
    cfg.timeoutIntervalForRequest = 15.0;
    cfg.timeoutIntervalForResource = 30.0;
    cfg.HTTPMaximumConnectionsPerHost = 4;
    _session = [NSURLSession sessionWithConfiguration:cfg
                                             delegate:self
                                        delegateQueue:_delegateQueue];
  }
  return self;
}

- (NSURLSessionDataTask *)fetchURL:(NSURL *)url completion:(void (^)(NSData *data))completion {
  if (!IsHTTPURL(url)) {
    return nil;
  }
  NSURLSessionDataTask *task = [self.session dataTaskWithURL:url];
  NSNumber *key = @(task.taskIdentifier);
  UniArtworkDownloadEntry *entry = [[UniArtworkDownloadEntry alloc] init];
  entry.completion = completion;
  [self.delegateQueue addOperationWithBlock:^{
    self.entries[key] = entry;
    [task resume];
  }];
  return task;
}

- (void)URLSession:(NSURLSession *)session
              dataTask:(NSURLSessionDataTask *)dataTask
    didReceiveResponse:(NSURLResponse *)response
     completionHandler:(void (^)(NSURLSessionResponseDisposition))completionHandler {
  (void)session;
  UniArtworkDownloadEntry *entry = self.entries[@(dataTask.taskIdentifier)];
  if (entry == nil || ![response isKindOfClass:[NSHTTPURLResponse class]]) {
    completionHandler(NSURLSessionResponseCancel);
    return;
  }
  NSHTTPURLResponse *http = (NSHTTPURLResponse *)response;
  if (http.statusCode < 200 || http.statusCode >= 300 ||
      response.expectedContentLength > (int64_t)kMaxArtworkBytes) {
    completionHandler(NSURLSessionResponseCancel);
    return;
  }
  NSUInteger cap =
      response.expectedContentLength > 0 ? (NSUInteger)response.expectedContentLength : 0;
  entry.buffer = [NSMutableData dataWithCapacity:cap];
  completionHandler(NSURLSessionResponseAllow);
}

- (void)URLSession:(NSURLSession *)session
          dataTask:(NSURLSessionDataTask *)dataTask
    didReceiveData:(NSData *)data {
  (void)session;
  UniArtworkDownloadEntry *entry = self.entries[@(dataTask.taskIdentifier)];
  if (entry == nil || entry.buffer == nil) {
    return;
  }
  if (data.length > kMaxArtworkBytes - entry.buffer.length) {
    entry.buffer = nil;
    [dataTask cancel];
    return;
  }
  [entry.buffer appendData:data];
}

- (void)URLSession:(NSURLSession *)session
                    task:(NSURLSessionTask *)task
    didCompleteWithError:(NSError *)error {
  (void)session;
  NSNumber *key = @(task.taskIdentifier);
  UniArtworkDownloadEntry *entry = self.entries[key];
  [self.entries removeObjectForKey:key];
  if (entry == nil || error != nil || entry.buffer.length == 0 || entry.completion == nil) {
    return;
  }
  NSData *data = entry.buffer;
  entry.buffer = nil;
  void (^completion)(NSData *) = entry.completion;
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
    completion(data);
  });
}
@end

@interface UniPlayerController : NSObject {
 @public
  _Atomic uint64_t _artworkGen;
  _Atomic uint64_t _playbackGen;
}
@property(nonatomic, strong) AVPlayer *player;
@property(nonatomic, strong) AVPlayerItem *currentItem;
@property(nonatomic, strong) id timeObserver;
@property(nonatomic, assign) uint64_t handler;
@property(nonatomic, assign) BOOL remoteInstalled;
@property(nonatomic, copy) NSString *artworkURL;
@property(nonatomic, strong) MPMediaItemArtwork *artworkObj;
@property(nonatomic, strong) NSURLSessionDataTask *activeArtTask;
@property(nonatomic, assign) float volume;
@property(nonatomic, assign) int64_t lastTickPosMs;
@property(nonatomic, assign) int64_t lastTickDurMs;
@property(nonatomic, assign) BOOL seekInFlight;
@property(nonatomic, assign) BOOL hasPendingSeek;
@property(nonatomic, assign) double pendingSeekSeconds;
@property(nonatomic, assign) uint64_t seekGen;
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
  [_activeArtTask cancel];
  _activeArtTask = nil;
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

- (uint64_t)bumpArtworkGen {
  return atomic_fetch_add(&_artworkGen, 1ULL) + 1ULL;
}

- (uint64_t)currentArtworkGen {
  return atomic_load(&_artworkGen);
}

- (uint64_t)bumpPlaybackGen {
  return atomic_fetch_add(&_playbackGen, 1ULL) + 1ULL;
}

- (uint64_t)currentPlaybackGen {
  return atomic_load(&_playbackGen);
}

- (void)detachCurrentItem {
  [self bumpPlaybackGen];
  self.seekGen++;
  self.seekInFlight = NO;
  self.hasPendingSeek = NO;
  self.lastTickPosMs = -1;
  self.lastTickDurMs = -1;
  if (self.currentItem == nil) {
    return;
  }
  AVPlayerItem *oldItem = self.currentItem;
  self.currentItem = nil;
  [oldItem removeObserver:self forKeyPath:@"status" context:(void *)kItemStatusContext];
  NSNotificationCenter *center = [NSNotificationCenter defaultCenter];
  [center removeObserver:self name:AVPlayerItemDidPlayToEndTimeNotification object:oldItem];
  [center removeObserver:self name:AVPlayerItemFailedToPlayToEndTimeNotification object:oldItem];
}

- (void)handleStatusForItem:(AVPlayerItem *)item gen:(uint64_t)gen {
  if (item == nil || item != self.currentItem || [self currentPlaybackGen] != gen) {
    return;
  }
  if (item.status == AVPlayerItemStatusReadyToPlay) {
    [self postJSON:@{@"kind" : @"ready", @"duration" : @(ValidSeconds(item.duration))}];
  } else if (item.status == AVPlayerItemStatusFailed) {
    NSString *desc = item.error.localizedDescription;
    [self postJSON:@{@"kind" : @"failed", @"message" : (desc != nil ? desc : @"Playback failed")}];
  }
}

- (void)observeValueForKeyPath:(NSString *)keyPath
                      ofObject:(id)object
                        change:(NSDictionary *)change
                       context:(void *)context {
  if (context != kItemStatusContext) {
    [super observeValueForKeyPath:keyPath ofObject:object change:change context:context];
    return;
  }
  AVPlayerItem *item = [object isKindOfClass:[AVPlayerItem class]] ? (AVPlayerItem *)object : nil;
  if (item == nil) {
    return;
  }
  uint64_t gen = [self currentPlaybackGen];
  if (![NSThread isMainThread]) {
    __weak UniPlayerController *weakSelf = self;
    dispatch_async(dispatch_get_main_queue(), ^{
      [weakSelf handleStatusForItem:item gen:gen];
    });
    return;
  }
  [self handleStatusForItem:item gen:gen];
}

- (void)handleItemEnded:(AVPlayerItem *)item gen:(uint64_t)gen {
  if (item != nil && item == self.currentItem && [self currentPlaybackGen] == gen) {
    [self postJSON:@{@"kind" : @"ended"}];
  }
}

- (void)handleItemFailed:(AVPlayerItem *)item gen:(uint64_t)gen message:(NSString *)desc {
  if (item != nil && item == self.currentItem && [self currentPlaybackGen] == gen) {
    [self postJSON:@{@"kind" : @"failed", @"message" : (desc != nil ? desc : @"Playback error")}];
  }
}

- (void)onItemEnded:(NSNotification *)note {
  AVPlayerItem *item =
      [note.object isKindOfClass:[AVPlayerItem class]] ? (AVPlayerItem *)note.object : nil;
  if (item == nil) {
    return;
  }
  uint64_t gen = [self currentPlaybackGen];
  if (![NSThread isMainThread]) {
    __weak UniPlayerController *weakSelf = self;
    dispatch_async(dispatch_get_main_queue(), ^{
      [weakSelf handleItemEnded:item gen:gen];
    });
    return;
  }
  [self handleItemEnded:item gen:gen];
}

- (void)onItemFailed:(NSNotification *)note {
  AVPlayerItem *item =
      [note.object isKindOfClass:[AVPlayerItem class]] ? (AVPlayerItem *)note.object : nil;
  if (item == nil) {
    return;
  }
  uint64_t gen = [self currentPlaybackGen];
  NSError *err = note.userInfo[AVPlayerItemFailedToPlayToEndTimeErrorKey];
  NSString *desc = err.localizedDescription;
  if (![NSThread isMainThread]) {
    __weak UniPlayerController *weakSelf = self;
    dispatch_async(dispatch_get_main_queue(), ^{
      [weakSelf handleItemFailed:item gen:gen message:desc];
    });
    return;
  }
  [self handleItemFailed:item gen:gen message:desc];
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
                                  int written = snprintf(
                                      buf, sizeof(buf),
                                      "{\"kind\":\"tick\",\"position\":%.3f,\"duration\":%.3f}",
                                      pos, dur);
                                  if (written > 0 && (size_t)written < sizeof(buf)) {
                                    SPLPostEvent(strongSelf.handler, buf);
                                  }
                                }];
  }
  [self installRemoteCommands];
}

- (void)applyArtwork:(NSImage *)image forURL:(NSString *)artURL gen:(uint64_t)gen {
  if ([self currentArtworkGen] != gen || ![self.artworkURL isEqualToString:artURL] ||
      image.size.width <= 0.0 || image.size.height <= 0.0) {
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

- (void)issueSeekToSeconds:(double)seconds {
  if (self.player == nil || self.currentItem == nil) {
    self.seekInFlight = NO;
    self.hasPendingSeek = NO;
    return;
  }
  self.seekInFlight = YES;
  self.hasPendingSeek = NO;
  uint64_t sGen = self.seekGen;
  uint64_t pGen = [self currentPlaybackGen];
  CMTime target = CMTimeMakeWithSeconds(seconds, 600);
  __weak UniPlayerController *weakSelf = self;
  [self.player seekToTime:target
        completionHandler:^(BOOL finished) {
          (void)finished;
          dispatch_async(dispatch_get_main_queue(), ^{
            UniPlayerController *strongSelf = weakSelf;
            if (strongSelf == nil || strongSelf.seekGen != sGen ||
                [strongSelf currentPlaybackGen] != pGen) {
              return;
            }
            if (strongSelf.hasPendingSeek) {
              double nextSec = strongSelf.pendingSeekSeconds;
              [strongSelf issueSeekToSeconds:nextSec];
            } else {
              strongSelf.seekInFlight = NO;
            }
          });
        }];
}

- (void)requestSeek:(double)seconds {
  double clamped = (isfinite(seconds) && seconds > 0.0) ? seconds : 0.0;
  if (self.player == nil || self.currentItem == nil) {
    return;
  }
  if (self.seekInFlight) {
    self.pendingSeekSeconds = clamped;
    self.hasPendingSeek = YES;
    return;
  }
  [self issueSeekToSeconds:clamped];
}

@end

static NSURL *ParseMediaURL(NSString *urlStr) {
  if ([urlStr hasPrefix:@"/"]) {
    return [NSURL fileURLWithPath:urlStr];
  }
  if ([urlStr hasPrefix:@"file://"]) {
    NSURL *parsed = [NSURL URLWithString:urlStr];
    if (parsed != nil && parsed.isFileURL) {
      return parsed;
    }
    return [NSURL fileURLWithPath:[urlStr substringFromIndex:7]];
  }
  NSURL *parsed = [NSURL URLWithString:urlStr];
  return IsHTTPURL(parsed) ? parsed : nil;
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
  if (isfinite(duration) && duration > 0.0) {
    info[MPMediaItemPropertyPlaybackDuration] = @(duration);
  }
  info[MPNowPlayingInfoPropertyElapsedPlaybackTime] =
      @((isfinite(elapsed) && elapsed > 0.0) ? elapsed : 0.0);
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

  NSMutableDictionary<NSString *, NSString *> *headers = [[NSMutableDictionary alloc] init];
  if (headersJson != NULL && headersJson[0] != '\0') {
    NSData *data = [SafeUTF8String(headersJson) dataUsingEncoding:NSUTF8StringEncoding];
    if (data != nil) {
      id parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
      if ([parsed isKindOfClass:[NSDictionary class]]) {
        NSDictionary *dict = (NSDictionary *)parsed;
        for (id key in dict) {
          id val = dict[key];
          if ([key isKindOfClass:[NSString class]] && [val isKindOfClass:[NSString class]]) {
            headers[(NSString *)key] = (NSString *)val;
          }
        }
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

void UNIPlayerSeek(double seconds) { [[UniPlayerController shared] requestSeek:seconds]; }

void UNIPlayerSetVolume(double volume) {
  double clamped = isfinite(volume) ? fmin(fmax(volume, 0.0), 1.0) : 1.0;
  UniPlayerController *ctrl = [UniPlayerController shared];
  ctrl.volume = (float)clamped;
  if (ctrl.player != nil) {
    ctrl.player.volume = ctrl.volume;
  }
}

static void DispatchArtworkIfCurrent(UniPlayerController *ctrl, NSData *data, NSImage *img,
                                     NSString *artURL, uint64_t artGen) {
  if ([ctrl currentArtworkGen] != artGen) {
    return;
  }
  NSImage *decoded = img != nil ? img : DecodeArtworkData(data);
  if (decoded == nil || [ctrl currentArtworkGen] != artGen) {
    return;
  }
  dispatch_async(dispatch_get_main_queue(), ^{
    [ctrl applyArtwork:decoded forURL:artURL gen:artGen];
  });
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
    [ctrl.activeArtTask cancel];
    ctrl.activeArtTask = nil;
    ctrl.artworkURL = nil;
    ctrl.artworkObj = nil;
    [ctrl bumpArtworkGen];
    return;
  }

  MPMediaItemArtwork *art =
      (artURL.length > 0 && [artURL isEqualToString:ctrl.artworkURL]) ? ctrl.artworkObj : nil;
  ApplyNowPlayingDict(titleStr, artistStr, albumStr, duration, elapsed, playing ? YES : NO, art);

  if (artURL.length == 0) {
    [ctrl.activeArtTask cancel];
    ctrl.activeArtTask = nil;
    ctrl.artworkURL = nil;
    ctrl.artworkObj = nil;
    [ctrl bumpArtworkGen];
    return;
  }
  if ([artURL isEqualToString:ctrl.artworkURL]) {
    return;
  }
  [ctrl.activeArtTask cancel];
  ctrl.activeArtTask = nil;
  ctrl.artworkURL = artURL;
  ctrl.artworkObj = nil;
  uint64_t artGen = [ctrl bumpArtworkGen];

  NSString *localPath = nil;
  if ([artURL hasPrefix:@"/"]) {
    localPath = artURL;
  } else if ([artURL hasPrefix:@"file://"]) {
    NSURL *fileURL = [NSURL URLWithString:artURL];
    localPath =
        (fileURL != nil && fileURL.isFileURL) ? fileURL.path : [artURL substringFromIndex:7];
  }
  if (localPath.length > 0) {
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
      @autoreleasepool {
        if ([ctrl currentArtworkGen] != artGen) {
          return;
        }
        DispatchArtworkIfCurrent(ctrl, nil, DecodeArtworkFile(localPath), artURL, artGen);
      }
    });
    return;
  }

  NSURL *nsurl = [NSURL URLWithString:artURL];
  if (!IsHTTPURL(nsurl)) {
    return;
  }
  ctrl.activeArtTask =
      [[UniArtworkSession shared] fetchURL:nsurl
                                completion:^(NSData *data) {
                                  @autoreleasepool {
                                    DispatchArtworkIfCurrent(ctrl, data, nil, artURL, artGen);
                                  }
                                }];
}
