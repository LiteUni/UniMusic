#import "motion.h"
#import "sapling_internal.h"

#import <ImageIO/ImageIO.h>
#include <fcntl.h>
#import <os/lock.h>
#include <stdatomic.h>
#include <sys/stat.h>
#include <unistd.h>

static const NSUInteger kMaxRemoteImageBytes = 16UL * 1024UL * 1024UL;
static const NSUInteger kMaxPendingCompressedBytes = 24UL * 1024UL * 1024UL;
static const NSUInteger kMaxInFlightJobs = 16UL;
static const uint64_t kMaxImagePixels = 64000000ULL;
static const double kMaxImageDim = 16384.0;
static const NSUInteger kImageCacheCostLimit = 64UL * 1024UL * 1024UL;

@interface SaplingCachedImage : NSObject
@property(nonatomic, strong) NSImage *image;
@property(nonatomic, assign) NSUInteger costBytes;
@end

@implementation SaplingCachedImage
@end

@class SaplingImageView;
@class SaplingImageLoadJob;

@interface SaplingImageSubscriber : NSObject
@property(nonatomic, weak) SaplingImageView *view;
@property(nonatomic, assign) uint64_t seq;
@property(nonatomic, assign) BOOL visible;
@property(nonatomic, assign) BOOL unsubscribed;
@end

@implementation SaplingImageSubscriber
@end

@interface SaplingImageLoadJob : NSObject
@property(nonatomic, copy) NSString *cacheKey;
@property(nonatomic, copy) NSString *localPath;
@property(nonatomic, strong) NSURL *remoteURL;
@property(nonatomic, assign) CGFloat maxPx;
@property(nonatomic, strong) NSMutableArray<SaplingImageSubscriber *> *subscribers;
@property(nonatomic, strong) NSURLSessionDataTask *task;
@property(nonatomic, strong) NSBlockOperation *decodeOp;
@property(nonatomic, strong) NSMutableData *buffer;
@property(nonatomic, assign) NSUInteger reservedBytes;
@property(nonatomic, assign) BOOL started;
@property(nonatomic, assign) BOOL cancelled;
@property(nonatomic, assign) BOOL visiblePriority;
@end

@implementation SaplingImageLoadJob
@end

@interface SaplingImageView : NSImageView {
 @public
  _Atomic uint64_t _loadSeq;
}
@property(nonatomic, assign) double targetSizePt;
@property(nonatomic, copy) NSString *placeholderSymbol;
@property(nonatomic, copy) NSString *currentURL;
@property(nonatomic, strong) SaplingImageSubscriber *activeSub;
@property(nonatomic, strong) SaplingImageLoadJob *activeJob;
@property(nonatomic, assign) BOOL placeholderBgActive;
- (uint64_t)bumpLoadSeq;
- (uint64_t)currentLoadSeq;
- (void)detachActiveJob;
@end

static BOOL IsHTTPURL(NSURL *url) {
  if (url == nil || url.host.length == 0) {
    return NO;
  }
  NSString *scheme = url.scheme.lowercaseString;
  return [scheme isEqualToString:@"http"] || [scheme isEqualToString:@"https"];
}

static NSOperationQueue *ImageDecodeQueue(void) {
  static NSOperationQueue *queue = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    queue = [[NSOperationQueue alloc] init];
    queue.maxConcurrentOperationCount = 4;
    queue.qualityOfService = NSQualityOfServiceUtility;
  });
  return queue;
}

static NSCache<NSString *, NSImage *> *ImageCache(void) {
  static NSCache<NSString *, NSImage *> *cache = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    cache = [[NSCache alloc] init];
    cache.countLimit = 512;
    cache.totalCostLimit = kImageCacheCostLimit;
  });
  return cache;
}

static BOOL ImageSourceWithinBounds(CGImageSourceRef src) {
  if (src == NULL || CGImageSourceGetCount(src) == 0) {
    return NO;
  }
  CFDictionaryRef props = CGImageSourceCopyPropertiesAtIndex(src, 0, NULL);
  if (props == NULL) {
    return NO;
  }
  NSDictionary *dict = CFBridgingRelease(props);
  NSNumber *wNum = dict[(id)kCGImagePropertyPixelWidth];
  NSNumber *hNum = dict[(id)kCGImagePropertyPixelHeight];
  if (![wNum isKindOfClass:[NSNumber class]] || ![hNum isKindOfClass:[NSNumber class]]) {
    return NO;
  }
  double w = wNum.doubleValue;
  double h = hNum.doubleValue;
  if (!isfinite(w) || !isfinite(h) || w <= 0.0 || h <= 0.0 || w > kMaxImageDim ||
      h > kMaxImageDim) {
    return NO;
  }
  return ((uint64_t)w * (uint64_t)h) <= kMaxImagePixels;
}

static SaplingCachedImage *DecodeThumbnailFromSource(CGImageSourceRef src, CGFloat maxPx) {
  if (!ImageSourceWithinBounds(src)) {
    return nil;
  }
  NSDictionary *opts = @{
    (id)kCGImageSourceCreateThumbnailFromImageAlways : @YES,
    (id)kCGImageSourceCreateThumbnailWithTransform : @YES,
    (id)kCGImageSourceThumbnailMaxPixelSize : @(maxPx),
    (id)kCGImageSourceShouldCacheImmediately : @YES,
  };
  CGImageRef cgImg = CGImageSourceCreateThumbnailAtIndex(src, 0, (__bridge CFDictionaryRef)opts);
  if (cgImg == NULL) {
    return nil;
  }
  size_t bpr = CGImageGetBytesPerRow(cgImg);
  size_t h = CGImageGetHeight(cgImg);
  NSUInteger cost = (bpr > 0 && h > 0) ? (NSUInteger)(bpr * h) : 1024;
  NSImage *img = [[NSImage alloc] initWithCGImage:cgImg size:NSZeroSize];
  CGImageRelease(cgImg);
  SaplingCachedImage *entry = [[SaplingCachedImage alloc] init];
  entry.image = img;
  entry.costBytes = cost;
  return entry;
}

static SaplingCachedImage *DecodeThumbnailLocalPath(NSString *path, CGFloat maxPx) {
  int fd = open(path.fileSystemRepresentation, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
  if (fd < 0) {
    return nil;
  }
  struct stat st;
  BOOL isReg = (fstat(fd, &st) == 0 && S_ISREG(st.st_mode) && st.st_size > 0 &&
                (uint64_t)st.st_size <= kMaxRemoteImageBytes);
  close(fd);
  if (!isReg) {
    return nil;
  }
  NSURL *url = [NSURL fileURLWithPath:path];
  NSDictionary *srcOpts = @{(id)kCGImageSourceShouldCache : @NO};
  CGImageSourceRef src =
      CGImageSourceCreateWithURL((__bridge CFURLRef)url, (__bridge CFDictionaryRef)srcOpts);
  if (src == NULL) {
    return nil;
  }
  SaplingCachedImage *entry = DecodeThumbnailFromSource(src, maxPx);
  CFRelease(src);
  return entry;
}

static SaplingCachedImage *DecodeThumbnailData(NSData *data, CGFloat maxPx) {
  if (data.length == 0) {
    return nil;
  }
  NSDictionary *srcOpts = @{(id)kCGImageSourceShouldCache : @NO};
  CGImageSourceRef src =
      CGImageSourceCreateWithData((__bridge CFDataRef)data, (__bridge CFDictionaryRef)srcOpts);
  if (src == NULL) {
    return nil;
  }
  SaplingCachedImage *entry = DecodeThumbnailFromSource(src, maxPx);
  CFRelease(src);
  return entry;
}

@interface SaplingImageCoordinator : NSObject <NSURLSessionDataDelegate> {
  os_unfair_lock _lock;
  NSUInteger _pendingCompressedBytes;
}
@property(nonatomic, strong) NSURLSession *session;
@property(nonatomic, strong) NSOperationQueue *delegateQueue;
@property(nonatomic, strong) NSMutableDictionary<NSString *, SaplingImageLoadJob *> *jobsByKey;
@property(nonatomic, strong) NSMutableArray<SaplingImageLoadJob *> *activeJobs;
@property(nonatomic, strong) NSMutableArray<SaplingImageLoadJob *> *pendingJobs;
@property(nonatomic, strong) NSMutableDictionary<NSNumber *, SaplingImageLoadJob *> *jobsByTaskId;
+ (instancetype)shared;
- (void)enqueueView:(SaplingImageView *)view
                seq:(uint64_t)seq
           cacheKey:(NSString *)cacheKey
          localPath:(NSString *)localPath
          remoteURL:(NSURL *)remoteURL
              maxPx:(CGFloat)maxPx
            visible:(BOOL)visible;
- (void)unsubscribeSubscriber:(SaplingImageSubscriber *)sub fromJob:(SaplingImageLoadJob *)job;
@end

@implementation SaplingImageCoordinator
+ (instancetype)shared {
  static SaplingImageCoordinator *instance = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    instance = [[SaplingImageCoordinator alloc] init];
  });
  return instance;
}

- (instancetype)init {
  self = [super init];
  if (self != nil) {
    _lock = OS_UNFAIR_LOCK_INIT;
    _delegateQueue = [[NSOperationQueue alloc] init];
    _delegateQueue.maxConcurrentOperationCount = 1;
    _jobsByKey = [[NSMutableDictionary alloc] init];
    _activeJobs = [[NSMutableArray alloc] init];
    _pendingJobs = [[NSMutableArray alloc] init];
    _jobsByTaskId = [[NSMutableDictionary alloc] init];
    NSURLSessionConfiguration *cfg = [NSURLSessionConfiguration defaultSessionConfiguration];
    cfg.timeoutIntervalForRequest = 15.0;
    cfg.timeoutIntervalForResource = 30.0;
    cfg.HTTPMaximumConnectionsPerHost = 6;
    _session = [NSURLSession sessionWithConfiguration:cfg
                                             delegate:self
                                        delegateQueue:_delegateQueue];
  }
  return self;
}

- (void)releaseJobBufferLocked:(SaplingImageLoadJob *)job {
  if (job.reservedBytes > 0) {
    _pendingCompressedBytes = (_pendingCompressedBytes >= job.reservedBytes)
                                  ? (_pendingCompressedBytes - job.reservedBytes)
                                  : 0;
    job.reservedBytes = 0;
  }
  job.buffer = nil;
}

- (void)pruneDeadSubscribersLocked:(SaplingImageLoadJob *)job {
  BOOL anyVisible = NO;
  for (NSInteger i = (NSInteger)job.subscribers.count - 1; i >= 0; i--) {
    SaplingImageSubscriber *sub = job.subscribers[(NSUInteger)i];
    SaplingImageView *view = sub.view;
    if (sub.unsubscribed || view == nil || [view currentLoadSeq] != sub.seq) {
      [job.subscribers removeObjectAtIndex:(NSUInteger)i];
    } else if (sub.visible) {
      anyVisible = YES;
    }
  }
  job.visiblePriority = anyVisible;
}

- (NSArray<SaplingImageLoadJob *> *)popAdmissibleJobsLocked {
  NSMutableArray<SaplingImageLoadJob *> *toStart = nil;
  while (_activeJobs.count < kMaxInFlightJobs && _pendingJobs.count > 0) {
    NSUInteger pickIdx = 0;
    for (NSUInteger i = 0; i < _pendingJobs.count; i++) {
      if (_pendingJobs[i].visiblePriority) {
        pickIdx = i;
        break;
      }
    }
    SaplingImageLoadJob *nextJob = _pendingJobs[pickIdx];
    [_pendingJobs removeObjectAtIndex:pickIdx];
    [self pruneDeadSubscribersLocked:nextJob];
    if (nextJob.cancelled || nextJob.subscribers.count == 0) {
      nextJob.cancelled = YES;
      if (_jobsByKey[nextJob.cacheKey] == nextJob) {
        [_jobsByKey removeObjectForKey:nextJob.cacheKey];
      }
      continue;
    }
    [_activeJobs addObject:nextJob];
    nextJob.started = YES;
    if (toStart == nil) {
      toStart = [[NSMutableArray alloc] init];
    }
    [toStart addObject:nextJob];
  }
  return toStart;
}

- (void)finishAndDrainJob:(SaplingImageLoadJob *)job
               subListOut:(NSArray<SaplingImageSubscriber *> **)outSubs {
  NSArray<SaplingImageLoadJob *> *toStart = nil;
  os_unfair_lock_lock(&_lock);
  [self releaseJobBufferLocked:job];
  [_activeJobs removeObjectIdenticalTo:job];
  [_pendingJobs removeObjectIdenticalTo:job];
  if (_jobsByKey[job.cacheKey] == job) {
    [_jobsByKey removeObjectForKey:job.cacheKey];
  }
  if (outSubs != NULL) {
    [self pruneDeadSubscribersLocked:job];
    *outSubs = [job.subscribers copy];
    [job.subscribers removeAllObjects];
  }
  toStart = [self popAdmissibleJobsLocked];
  os_unfair_lock_unlock(&_lock);
  for (SaplingImageLoadJob *nextJob in toStart) {
    [self startJob:nextJob];
  }
}

static void AddImageFadeTransition(NSView *view) {
  if (SPLViewEffectivelyVisible(view) && !SPLReduceMotion() &&
      !SPLViewInActivelyScrollingList(view) && view.layer != nil) {
    CATransition *fade = [CATransition animation];
    fade.type = kCATransitionFade;
    fade.duration = kSaplingMotionModerateExit;
    fade.timingFunction = SPLEaseEnter();
    [view.layer addAnimation:fade forKey:@"saplingImageFade"];
  }
}

- (void)scheduleDecodeForJob:(SaplingImageLoadJob *)job isLocal:(BOOL)isLocal {
  __weak SaplingImageCoordinator *weakSelf = self;
  NSBlockOperation *op = [NSBlockOperation blockOperationWithBlock:^{
    @autoreleasepool {
      SaplingImageCoordinator *strongSelf = weakSelf;
      if (strongSelf == nil) {
        return;
      }
      NSData *rawData = nil;
      os_unfair_lock_lock(&strongSelf->_lock);
      [strongSelf pruneDeadSubscribersLocked:job];
      BOOL abortJob = job.cancelled || job.subscribers.count == 0;
      if (!abortJob && !isLocal) {
        rawData = job.buffer;
      }
      os_unfair_lock_unlock(&strongSelf->_lock);

      if (abortJob) {
        [strongSelf finishAndDrainJob:job subListOut:NULL];
        return;
      }

      SaplingCachedImage *entry = isLocal ? DecodeThumbnailLocalPath(job.localPath, job.maxPx)
                                          : DecodeThumbnailData(rawData, job.maxPx);
      rawData = nil;
      NSArray<SaplingImageSubscriber *> *subs = nil;
      [strongSelf finishAndDrainJob:job subListOut:&subs];
      if (entry == nil || entry.image == nil || subs.count == 0) {
        return;
      }

      [ImageCache() setObject:entry.image forKey:job.cacheKey cost:entry.costBytes];
      dispatch_async(dispatch_get_main_queue(), ^{
        for (SaplingImageSubscriber *sub in subs) {
          SaplingImageView *view = sub.view;
          if (view == nil || sub.unsubscribed || [view currentLoadSeq] != sub.seq) {
            continue;
          }
          view.activeJob = nil;
          view.activeSub = nil;
          AddImageFadeTransition(view);
          view.image = entry.image;
        }
      });
    }
  }];

  os_unfair_lock_lock(&_lock);
  if (job.cancelled || job.subscribers.count == 0) {
    os_unfair_lock_unlock(&_lock);
    [self finishAndDrainJob:job subListOut:NULL];
    return;
  }
  job.decodeOp = op;
  op.queuePriority =
      job.visiblePriority ? NSOperationQueuePriorityHigh : NSOperationQueuePriorityNormal;
  os_unfair_lock_unlock(&_lock);
  [ImageDecodeQueue() addOperation:op];
}

- (void)startJob:(SaplingImageLoadJob *)job {
  if (job.localPath != nil) {
    [self scheduleDecodeForJob:job isLocal:YES];
    return;
  }
  NSURLSessionDataTask *task = [self.session dataTaskWithURL:job.remoteURL];
  NSNumber *taskKey = @(task.taskIdentifier);
  os_unfair_lock_lock(&_lock);
  if (job.cancelled || job.subscribers.count == 0) {
    os_unfair_lock_unlock(&_lock);
    [self finishAndDrainJob:job subListOut:NULL];
    return;
  }
  job.task = task;
  os_unfair_lock_unlock(&_lock);

  [self.delegateQueue addOperationWithBlock:^{
    os_unfair_lock_lock(&self->_lock);
    BOOL shouldCancel = job.cancelled || job.subscribers.count == 0;
    if (!shouldCancel) {
      self.jobsByTaskId[taskKey] = job;
    }
    os_unfair_lock_unlock(&self->_lock);
    if (shouldCancel) {
      [task cancel];
      [self finishAndDrainJob:job subListOut:NULL];
    } else {
      [task resume];
    }
  }];
}

- (void)enqueueView:(SaplingImageView *)view
                seq:(uint64_t)seq
           cacheKey:(NSString *)cacheKey
          localPath:(NSString *)localPath
          remoteURL:(NSURL *)remoteURL
              maxPx:(CGFloat)maxPx
            visible:(BOOL)visible {
  SaplingImageSubscriber *sub = [[SaplingImageSubscriber alloc] init];
  sub.view = view;
  sub.seq = seq;
  sub.visible = visible;

  SaplingImageLoadJob *startNow = nil;
  NSBlockOperation *opToBoost = nil;

  os_unfair_lock_lock(&_lock);
  SaplingImageLoadJob *existing = _jobsByKey[cacheKey];
  if (existing != nil && !existing.cancelled) {
    [existing.subscribers addObject:sub];
    if (visible) {
      existing.visiblePriority = YES;
      opToBoost = existing.decodeOp;
    }
    view.activeSub = sub;
    view.activeJob = existing;
    os_unfair_lock_unlock(&_lock);
    if (opToBoost != nil) {
      opToBoost.queuePriority = NSOperationQueuePriorityHigh;
    }
    return;
  }

  SaplingImageLoadJob *job = [[SaplingImageLoadJob alloc] init];
  job.cacheKey = cacheKey;
  job.localPath = localPath;
  job.remoteURL = remoteURL;
  job.maxPx = maxPx;
  job.visiblePriority = visible;
  job.subscribers = [[NSMutableArray alloc] initWithObjects:sub, nil];
  _jobsByKey[cacheKey] = job;
  view.activeSub = sub;
  view.activeJob = job;

  if (_activeJobs.count < kMaxInFlightJobs) {
    [_activeJobs addObject:job];
    job.started = YES;
    startNow = job;
  } else {
    [_pendingJobs addObject:job];
  }
  os_unfair_lock_unlock(&_lock);

  if (startNow != nil) {
    [self startJob:startNow];
  }
}

- (void)unsubscribeSubscriber:(SaplingImageSubscriber *)sub fromJob:(SaplingImageLoadJob *)job {
  sub.unsubscribed = YES;
  NSURLSessionDataTask *taskToCancel = nil;
  NSBlockOperation *opToCancel = nil;
  NSArray<SaplingImageLoadJob *> *toStart = nil;

  os_unfair_lock_lock(&_lock);
  [job.subscribers removeObjectIdenticalTo:sub];
  [self pruneDeadSubscribersLocked:job];
  if (job.subscribers.count == 0 && !job.cancelled) {
    job.cancelled = YES;
    taskToCancel = job.task;
    job.task = nil;
    opToCancel = job.decodeOp;
    job.decodeOp = nil;
    [self releaseJobBufferLocked:job];
    [_activeJobs removeObjectIdenticalTo:job];
    [_pendingJobs removeObjectIdenticalTo:job];
    if (_jobsByKey[job.cacheKey] == job) {
      [_jobsByKey removeObjectForKey:job.cacheKey];
    }
    toStart = [self popAdmissibleJobsLocked];
  }
  os_unfair_lock_unlock(&_lock);

  [taskToCancel cancel];
  [opToCancel cancel];
  for (SaplingImageLoadJob *nextJob in toStart) {
    [self startJob:nextJob];
  }
}

- (void)URLSession:(NSURLSession *)session
              dataTask:(NSURLSessionDataTask *)dataTask
    didReceiveResponse:(NSURLResponse *)response
     completionHandler:(void (^)(NSURLSessionResponseDisposition))completionHandler {
  (void)session;
  NSNumber *taskKey = @(dataTask.taskIdentifier);
  if (![response isKindOfClass:[NSHTTPURLResponse class]]) {
    completionHandler(NSURLSessionResponseCancel);
    return;
  }
  NSHTTPURLResponse *http = (NSHTTPURLResponse *)response;
  int64_t expected = response.expectedContentLength;
  if (http.statusCode < 200 || http.statusCode >= 300 || expected > (int64_t)kMaxRemoteImageBytes) {
    completionHandler(NSURLSessionResponseCancel);
    return;
  }

  os_unfair_lock_lock(&_lock);
  SaplingImageLoadJob *job = _jobsByTaskId[taskKey];
  if (job == nil || job.cancelled || job.subscribers.count == 0) {
    os_unfair_lock_unlock(&_lock);
    completionHandler(NSURLSessionResponseCancel);
    return;
  }
  if (expected > 0 && (NSUInteger)expected > kMaxPendingCompressedBytes - _pendingCompressedBytes) {
    [self releaseJobBufferLocked:job];
    os_unfair_lock_unlock(&_lock);
    completionHandler(NSURLSessionResponseCancel);
    return;
  }
  NSUInteger cap = expected > 0 ? (NSUInteger)expected : 0;
  job.buffer = [NSMutableData dataWithCapacity:cap];
  os_unfair_lock_unlock(&_lock);
  completionHandler(NSURLSessionResponseAllow);
}

- (void)URLSession:(NSURLSession *)session
          dataTask:(NSURLSessionDataTask *)dataTask
    didReceiveData:(NSData *)data {
  (void)session;
  NSNumber *taskKey = @(dataTask.taskIdentifier);
  BOOL cancelTask = NO;

  os_unfair_lock_lock(&_lock);
  SaplingImageLoadJob *job = _jobsByTaskId[taskKey];
  if (job == nil || job.cancelled || job.subscribers.count == 0 || job.buffer == nil) {
    if (job != nil) {
      [self releaseJobBufferLocked:job];
    }
    cancelTask = YES;
  } else if (data.length > kMaxRemoteImageBytes - job.buffer.length ||
             data.length > kMaxPendingCompressedBytes - _pendingCompressedBytes) {
    [self releaseJobBufferLocked:job];
    cancelTask = YES;
  } else {
    [job.buffer appendData:data];
    job.reservedBytes += data.length;
    _pendingCompressedBytes += data.length;
  }
  os_unfair_lock_unlock(&_lock);

  if (cancelTask) {
    [dataTask cancel];
  }
}

- (void)URLSession:(NSURLSession *)session
                    task:(NSURLSessionTask *)task
    didCompleteWithError:(NSError *)error {
  (void)session;
  NSNumber *taskKey = @(task.taskIdentifier);
  os_unfair_lock_lock(&_lock);
  SaplingImageLoadJob *job = _jobsByTaskId[taskKey];
  [_jobsByTaskId removeObjectForKey:taskKey];
  BOOL shouldDecode = (job != nil && !job.cancelled && error == nil && job.buffer.length > 0 &&
                       job.subscribers.count > 0);
  os_unfair_lock_unlock(&_lock);

  if (job == nil) {
    return;
  }
  if (!shouldDecode) {
    [self finishAndDrainJob:job subListOut:NULL];
    return;
  }
  [self scheduleDecodeForJob:job isLocal:NO];
}
@end

@implementation SaplingImageView
- (void)dealloc {
  [self detachActiveJob];
}

- (uint64_t)bumpLoadSeq {
  return atomic_fetch_add(&_loadSeq, 1ULL) + 1ULL;
}

- (uint64_t)currentLoadSeq {
  return atomic_load(&_loadSeq);
}

- (void)detachActiveJob {
  if (_activeJob != nil && _activeSub != nil) {
    [[SaplingImageCoordinator shared] unsubscribeSubscriber:_activeSub fromJob:_activeJob];
  }
  _activeJob = nil;
  _activeSub = nil;
}
@end

static NSImage *PlaceholderImageForView(SaplingImageView *view) {
  if (view.placeholderSymbol.length == 0) {
    return nil;
  }
  return [NSImage imageWithSystemSymbolName:view.placeholderSymbol accessibilityDescription:nil];
}

int64_t SPLImageCreate(double sizePt, double cornerRadius, const char *placeholderSymbol) {
  SaplingImageView *img = [[SaplingImageView alloc] init];
  img.translatesAutoresizingMaskIntoConstraints = NO;
  img.imageScaling = NSImageScaleProportionallyUpOrDown;
  img.targetSizePt = sizePt;
  img.placeholderSymbol = SPLStringFromUTF8(placeholderSymbol);
  img.wantsLayer = YES;
  img.layer.masksToBounds = YES;
  img.layer.cornerRadius = cornerRadius;
  if (cornerRadius > 0.0) {
    img.layer.borderWidth = 0.5;
    img.layer.borderColor = [NSColor.whiteColor colorWithAlphaComponent:0.12].CGColor;
  }
  if (sizePt > 0.0) {
    [img.widthAnchor constraintEqualToConstant:sizePt].active = YES;
    [img.heightAnchor constraintEqualToConstant:sizePt].active = YES;
  }
  return SPLPutHandle(img);
}

void SPLImageSetUrl(int64_t handle, const char *url) {
  @autoreleasepool {
    id obj = SPLGetHandle(handle);
    if (![obj isKindOfClass:[SaplingImageView class]]) {
      return;
    }
    SaplingImageView *imgView = (SaplingImageView *)obj;
    NSString *prevUrl = imgView.currentURL;
    NSString *urlStr = SPLStringFromUTF8(url);
    if ([prevUrl isEqualToString:urlStr] && (imgView.image != nil || imgView.activeJob != nil)) {
      return;
    }
    [imgView detachActiveJob];
    if (!imgView.placeholderBgActive) {
      imgView.placeholderBgActive = YES;
      imgView.layer.backgroundColor =
          [NSColor.quaternaryLabelColor colorWithAlphaComponent:0.25].CGColor;
    }
    uint64_t seq = [imgView bumpLoadSeq];
    imgView.currentURL = urlStr;
    if (urlStr.length == 0) {
      imgView.image = PlaceholderImageForView(imgView);
      return;
    }

    CGFloat decodeBase = imgView.targetSizePt > 0.0 ? (CGFloat)imgView.targetSizePt : 40.0;
    CGFloat maxPx = fmax(64.0, ceil(decodeBase * 3.0));
    NSString *cacheKey = [NSString stringWithFormat:@"%@|%.0f", urlStr, maxPx];
    NSImage *cached = [ImageCache() objectForKey:cacheKey];
    if (cached != nil) {
      if (prevUrl != nil && ![prevUrl isEqualToString:urlStr]) {
        AddImageFadeTransition(imgView);
      }
      imgView.image = cached;
      return;
    }

    NSString *localPath = nil;
    if ([urlStr hasPrefix:@"/"]) {
      localPath = urlStr;
    } else if ([urlStr hasPrefix:@"file://"]) {
      NSURL *parsedFile = [NSURL URLWithString:urlStr];
      localPath = (parsedFile != nil && parsedFile.isFileURL) ? parsedFile.path
                                                              : [urlStr substringFromIndex:7];
    }
    imgView.image = PlaceholderImageForView(imgView);
    BOOL visible = SPLViewEffectivelyVisible(imgView);
    if (localPath.length > 0) {
      [[SaplingImageCoordinator shared] enqueueView:imgView
                                                seq:seq
                                           cacheKey:cacheKey
                                          localPath:localPath
                                          remoteURL:nil
                                              maxPx:maxPx
                                            visible:visible];
      return;
    }

    NSURL *nsurl = [NSURL URLWithString:urlStr];
    if (!IsHTTPURL(nsurl)) {
      return;
    }
    [[SaplingImageCoordinator shared] enqueueView:imgView
                                              seq:seq
                                         cacheKey:cacheKey
                                        localPath:nil
                                        remoteURL:nsurl
                                            maxPx:maxPx
                                          visible:visible];
  }
}

void SPLImageSetSymbol(int64_t handle, const char *symbolName) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingImageView class]]) {
    return;
  }
  SaplingImageView *imgView = (SaplingImageView *)obj;
  [imgView detachActiveJob];
  [imgView bumpLoadSeq];
  imgView.currentURL = nil;
  imgView.placeholderBgActive = NO;
  imgView.layer.backgroundColor = nil;
  imgView.layer.borderWidth = 0.0;
  imgView.contentTintColor = [NSColor secondaryLabelColor];
  NSString *name = SPLStringFromUTF8(symbolName);
  imgView.image =
      name.length > 0 ? [NSImage imageWithSystemSymbolName:name accessibilityDescription:nil] : nil;
}

void SPLImageSetCorner(int64_t handle, double cornerRadius) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSImageView class]]) {
    return;
  }
  NSImageView *view = (NSImageView *)obj;
  view.wantsLayer = YES;
  view.layer.masksToBounds = YES;
  view.layer.cornerRadius = cornerRadius;
}
