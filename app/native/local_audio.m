#import "unimusic_app.h"

#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#import <os/lock.h>
#include <stdatomic.h>
#include <sys/stat.h>
#include <unistd.h>

#import "flac_parser.h"
#import "sapling_bridge.h"

static const size_t kMaxLocalLrcBytes = 2UL * 1024UL * 1024UL;

static _Atomic uint64_t gScanSeq = 0;
static NSString *gIndexPath = nil;
static NSMutableDictionary *gIndexDict = nil;
static uint64_t gIndexRevision = 0;
static BOOL gIndexDirty = NO;
static BOOL gPersistScheduled = NO;
static const int64_t kIndexPersistDelayNs = 250LL * NSEC_PER_MSEC;

static void PostJSONArrayEvent(uint64_t handler, NSArray *results) {
  if (results.count == 0) {
    SPLPostEvent(handler, "[]");
    return;
  }
  NSData *json = [NSJSONSerialization dataWithJSONObject:results options:0 error:nil];
  if (json == nil || json.length == 0) {
    SPLPostEvent(handler, "[]");
    return;
  }
  NSMutableData *buf = [NSMutableData dataWithCapacity:json.length + 1];
  if (buf == nil) {
    SPLPostEvent(handler, "[]");
    return;
  }
  [buf appendData:json];
  uint8_t nul = 0;
  [buf appendBytes:&nul length:1];
  SPLPostEvent(handler, (const char *)buf.bytes);
}

static NSOperationQueue *HydrationQueue(void) {
  static NSOperationQueue *queue = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    queue = [[NSOperationQueue alloc] init];
    queue.maxConcurrentOperationCount = 4;
    queue.qualityOfService = NSQualityOfServiceUserInitiated;
  });
  return queue;
}

static NSSet<NSString *> *AudioExtensions(void) {
  static NSSet<NSString *> *gExts = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    gExts = [NSSet setWithArray:@[
      @"mp3", @"flac", @"m4a", @"mp4", @"wav", @"aac", @"aiff", @"aif", @"alac", @"ogg", @"opus"
    ]];
  });
  return gExts;
}

static uint64_t Fnv1a64(NSString *str) {
  uint64_t hash = 14695981039346656037ULL;
  const char *p = str.UTF8String;
  while (p != NULL && *p != '\0') {
    hash ^= (uint8_t)*p;
    p++;
    hash *= 1099511628211ULL;
  }
  return hash;
}

static NSDictionary *SkeletonTrackForPath(NSString *filePath) {
  NSString *title = @"";
  NSString *artist = @"";
  UNIExtractStemFallback(filePath, &title, &artist);
  return @{
    @"platform" : @"本地音乐",
    @"id" : filePath,
    @"title" : (title != nil ? title : @""),
    @"artist" : (artist.length > 0 ? artist : @"未知歌手"),
    @"album" : @"",
    @"artwork" : @"",
    @"duration" : @(0),
    @"raw" : @"unhydrated",
  };
}

static NSDictionary *InspectAudioFile(NSString *filePath, NSString *artCacheDir) {
  NSString *title = @"";
  NSString *artist = @"";
  NSString *album = @"";
  NSData *artData = nil;
  NSInteger durInt = 0;

  BOOL parsedFast = NO;
  if ([filePath.pathExtension.lowercaseString isEqualToString:@"flac"]) {
    parsedFast = (UNIParseFlacFile(filePath, &title, &artist, &album, NULL,
                                   artCacheDir.length > 0 ? &artData : NULL,
                                   &durInt) == UNIFlacParseStatusComplete);
  }

  if (!parsedFast) {
    NSURL *url = [NSURL fileURLWithPath:filePath];
    AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url
                                            options:@{
                                              AVURLAssetPreferPreciseDurationAndTimingKey : @NO
                                            }];
    for (AVMetadataItem *item in asset.commonMetadata) {
      if ([item.commonKey isEqualToString:AVMetadataCommonKeyTitle] && title.length == 0) {
        NSString *val = item.stringValue;
        title = val != nil ? val : @"";
      } else if ([item.commonKey isEqualToString:AVMetadataCommonKeyArtist] && artist.length == 0) {
        NSString *val = item.stringValue;
        artist = val != nil ? val : @"";
      } else if ([item.commonKey isEqualToString:AVMetadataCommonKeyAlbumName] &&
                 album.length == 0) {
        NSString *val = item.stringValue;
        album = val != nil ? val : @"";
      } else if ([item.commonKey isEqualToString:AVMetadataCommonKeyArtwork] && artData == nil) {
        artData = item.dataValue;
      }
    }
    CMTime dur = asset.duration;
    double sec = (CMTIME_IS_VALID(dur) && !CMTIME_IS_INDEFINITE(dur)) ? CMTimeGetSeconds(dur) : 0.0;
    durInt = (isfinite(sec) && sec > 0.0) ? llround(sec) : 0;
  }

  NSCharacterSet *ws = [NSCharacterSet whitespaceAndNewlineCharacterSet];
  title = [title stringByTrimmingCharactersInSet:ws];
  artist = [artist stringByTrimmingCharactersInSet:ws];
  album = [album stringByTrimmingCharactersInSet:ws];
  UNIExtractStemFallback(filePath, &title, &artist);

  NSString *artPath = @"";
  if (artData.length > 0 && artCacheDir.length > 0) {
    NSString *fileName = [NSString stringWithFormat:@"%016llx.jpg", Fnv1a64(filePath)];
    NSString *cached = [artCacheDir stringByAppendingPathComponent:fileName];
    if (UNISaveArtworkThumbnail(artData, cached)) {
      artPath = cached;
    }
  }

  return @{
    @"platform" : @"本地音乐",
    @"id" : filePath,
    @"title" : (title != nil ? title : @""),
    @"artist" : (artist.length > 0 ? artist : @"未知歌手"),
    @"album" : (album != nil ? album : @""),
    @"artwork" : artPath,
    @"duration" : @(durInt),
    @"raw" : @"",
  };
}

static dispatch_queue_t CacheIndexQueue(void) {
  static dispatch_queue_t gQueue = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    gQueue = dispatch_queue_create("com.unimusic.localindex", DISPATCH_QUEUE_SERIAL);
  });
  return gQueue;
}

static dispatch_queue_t CachePersistQueue(void) {
  static dispatch_queue_t gQueue = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    gQueue = dispatch_queue_create("com.unimusic.localindex.persist", DISPATCH_QUEUE_SERIAL);
  });
  return gQueue;
}

static NSMutableDictionary *EnsureIndexLoadedLocked(NSString *indexPath) {
  if (indexPath.length == 0) {
    return nil;
  }
  if (gIndexDict == nil || ![gIndexPath isEqualToString:indexPath]) {
    gIndexPath = [indexPath copy];
    gIndexDict = [[NSMutableDictionary alloc] init];
    gIndexDirty = NO;
    gIndexRevision++;
    NSData *idxData = [NSData dataWithContentsOfFile:indexPath];
    if (idxData != nil) {
      id parsed = [NSJSONSerialization JSONObjectWithData:idxData options:0 error:nil];
      if ([parsed isKindOfClass:[NSDictionary class]]) {
        [gIndexDict addEntriesFromDictionary:(NSDictionary *)parsed];
      }
    }
  }
  return gIndexDict;
}

static NSDictionary *LookupIndexHitsForEntries(NSString *indexPath,
                                               NSArray<NSDictionary *> *entries,
                                               NSFileManager *fm) {
  if (indexPath.length == 0 || entries.count == 0) {
    return @{};
  }
  NSMutableDictionary *candidates = [NSMutableDictionary dictionaryWithCapacity:entries.count];
  dispatch_sync(CacheIndexQueue(), ^{
    NSMutableDictionary *dict = EnsureIndexLoadedLocked(indexPath);
    if (dict == nil) {
      return;
    }
    for (NSDictionary *meta in entries) {
      NSString *stdPath = meta[@"path"];
      id rawEntry = dict[stdPath];
      if (![rawEntry isKindOfClass:[NSDictionary class]]) {
        continue;
      }
      NSDictionary *cached = (NSDictionary *)rawEntry;
      id rawMtime = cached[@"mtime"];
      id rawSize = cached[@"size"];
      id rawTrack = cached[@"track"];
      if ([rawMtime isKindOfClass:[NSNumber class]] && [rawSize isKindOfClass:[NSNumber class]] &&
          [rawTrack isKindOfClass:[NSDictionary class]] &&
          ((NSNumber *)rawMtime).longLongValue == [meta[@"mtime"] longLongValue] &&
          ((NSNumber *)rawSize).longLongValue == [meta[@"size"] longLongValue]) {
        candidates[stdPath] = rawTrack;
      }
    }
  });
  if (candidates.count == 0) {
    return @{};
  }
  NSMutableDictionary *valid = [NSMutableDictionary dictionaryWithCapacity:candidates.count];
  [candidates
      enumerateKeysAndObjectsUsingBlock:^(NSString *stdPath, NSDictionary *track, BOOL *stop) {
        (void)stop;
        id rawArt = track[@"artwork"];
        if ([rawArt isKindOfClass:[NSString class]]) {
          NSString *art = (NSString *)rawArt;
          if (art.length > 0 && ![fm fileExistsAtPath:art]) {
            return;
          }
          valid[stdPath] = track;
        } else if (rawArt == nil) {
          valid[stdPath] = track;
        }
      }];
  return valid;
}

static void ScheduleCoalescedPersistLocked(void);

static void FlushIndexPersist(void) {
  __block NSString *pathCopy = nil;
  __block NSDictionary *snapshot = nil;
  __block uint64_t snapRev = 0;
  dispatch_sync(CacheIndexQueue(), ^{
    gPersistScheduled = NO;
    if (!gIndexDirty || gIndexDict == nil || gIndexPath.length == 0) {
      return;
    }
    pathCopy = [gIndexPath copy];
    snapshot = [gIndexDict copy];
    snapRev = gIndexRevision;
  });
  if (snapshot == nil || pathCopy.length == 0) {
    return;
  }
  NSData *idxData = [NSJSONSerialization dataWithJSONObject:snapshot options:0 error:nil];
  BOOL wrote = (idxData != nil) && [idxData writeToFile:pathCopy atomically:YES];
  dispatch_sync(CacheIndexQueue(), ^{
    if (gIndexRevision == snapRev && [gIndexPath isEqualToString:pathCopy]) {
      if (wrote) {
        gIndexDirty = NO;
      }
    } else if (gIndexDirty && !gPersistScheduled) {
      ScheduleCoalescedPersistLocked();
    }
  });
}

static void ScheduleCoalescedPersistLocked(void) {
  if (gPersistScheduled) {
    return;
  }
  gPersistScheduled = YES;
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, kIndexPersistDelayNs), CachePersistQueue(), ^{
    FlushIndexPersist();
  });
}

static void MergeAndSchedulePersistIndex(NSString *indexPath, NSDictionary *updates) {
  if (indexPath.length == 0 || updates.count == 0) {
    return;
  }
  dispatch_sync(CacheIndexQueue(), ^{
    NSMutableDictionary *dict = EnsureIndexLoadedLocked(indexPath);
    if (dict == nil) {
      return;
    }
    [dict addEntriesFromDictionary:updates];
    gIndexRevision++;
    gIndexDirty = YES;
    ScheduleCoalescedPersistLocked();
  });
}

static void AppendAudioEntry(NSMutableArray<NSDictionary *> *entries,
                             NSMutableDictionary<NSString *, NSNumber *> *seen,
                             NSSet<NSString *> *exts, NSString *rawPath, NSDate *mtime,
                             NSNumber *fileSize) {
  if (![exts containsObject:rawPath.pathExtension.lowercaseString]) {
    return;
  }
  NSString *stdPath = rawPath.stringByStandardizingPath;
  if (seen[stdPath] != nil) {
    return;
  }
  seen[stdPath] = @YES;
  int64_t mtimeMs = mtime != nil ? llround(mtime.timeIntervalSince1970 * 1000.0) : 0;
  int64_t sizeBytes = fileSize != nil ? fileSize.longLongValue : 0;
  [entries addObject:@{@"path" : stdPath, @"mtime" : @(mtimeMs), @"size" : @(sizeBytes)}];
}

static NSArray<NSDictionary *> *CollectAudioEntries(NSString *raw, BOOL allowDirectories,
                                                    uint64_t expectedSeq, NSFileManager *fm) {
  NSMutableArray<NSDictionary *> *entries = [[NSMutableArray alloc] init];
  NSMutableDictionary<NSString *, NSNumber *> *seen = [[NSMutableDictionary alloc] init];
  NSSet<NSString *> *exts = AudioExtensions();
  NSArray<NSURLResourceKey> *keys =
      @[ NSURLIsRegularFileKey, NSURLContentModificationDateKey, NSURLFileSizeKey ];
  NSCharacterSet *ws = [NSCharacterSet whitespaceAndNewlineCharacterSet];

  for (NSString *entry in [raw componentsSeparatedByString:@"\n"]) {
    if (expectedSeq != 0 && atomic_load(&gScanSeq) != expectedSeq) {
      return nil;
    }
    NSString *trimmed = [entry stringByTrimmingCharactersInSet:ws];
    if (trimmed.length == 0) {
      continue;
    }
    BOOL isDir = NO;
    if (![fm fileExistsAtPath:trimmed isDirectory:&isDir]) {
      continue;
    }
    if (!isDir) {
      NSDictionary *attrs = [fm attributesOfItemAtPath:trimmed error:nil];
      AppendAudioEntry(entries, seen, exts, trimmed, attrs[NSFileModificationDate],
                       attrs[NSFileSize]);
      continue;
    }
    if (!allowDirectories) {
      continue;
    }
    NSDirectoryEnumerator<NSURL *> *en = [fm enumeratorAtURL:[NSURL fileURLWithPath:trimmed]
                                  includingPropertiesForKeys:keys
                                                     options:NSDirectoryEnumerationSkipsHiddenFiles
                                                errorHandler:nil];
    for (NSURL *fileURL in en) {
      if (expectedSeq != 0 && atomic_load(&gScanSeq) != expectedSeq) {
        return nil;
      }
      NSNumber *isReg = nil;
      if (![fileURL getResourceValue:&isReg forKey:NSURLIsRegularFileKey error:nil] ||
          !isReg.boolValue) {
        continue;
      }
      NSDate *mtime = nil;
      NSNumber *fSize = nil;
      [fileURL getResourceValue:&mtime forKey:NSURLContentModificationDateKey error:nil];
      [fileURL getResourceValue:&fSize forKey:NSURLFileSizeKey error:nil];
      AppendAudioEntry(entries, seen, exts, fileURL.path, mtime, fSize);
    }
  }
  return entries;
}

void UNIScanLocalAudioAsync(const char *pathsNL, const char *cacheDir, uint64_t handler) {
  NSString *raw = pathsNL != NULL ? [[NSString alloc] initWithUTF8String:pathsNL] : @"";
  NSString *cacheRoot = cacheDir != NULL ? [[NSString alloc] initWithUTF8String:cacheDir] : @"";
  uint64_t mySeq = atomic_fetch_add(&gScanSeq, 1) + 1;

  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    @autoreleasepool {
      NSFileManager *fm = [[NSFileManager alloc] init];
      NSString *indexPath =
          cacheRoot.length > 0 ? [cacheRoot stringByAppendingPathComponent:@"index-v1.json"] : @"";
      NSArray<NSDictionary *> *entries = CollectAudioEntries(raw, YES, mySeq, fm);
      if (entries == nil || atomic_load(&gScanSeq) != mySeq) {
        return;
      }

      NSDictionary *hits = LookupIndexHitsForEntries(indexPath, entries, fm);
      if (atomic_load(&gScanSeq) != mySeq) {
        return;
      }

      NSMutableArray *results = [NSMutableArray arrayWithCapacity:entries.count];
      for (NSUInteger i = 0; i < entries.count; i++) {
        if ((i & 63U) == 63U && atomic_load(&gScanSeq) != mySeq) {
          return;
        }
        NSString *stdPath = entries[i][@"path"];
        NSDictionary *cached = hits[stdPath];
        [results addObject:(cached != nil ? cached : SkeletonTrackForPath(stdPath))];
      }
      if (atomic_load(&gScanSeq) != mySeq) {
        return;
      }
      PostJSONArrayEvent(handler, results);
    }
  });
}

void UNIHydrateLocalTracksAsync(const char *pathsNL, const char *cacheDir, uint64_t handler) {
  NSString *raw = pathsNL != NULL ? [[NSString alloc] initWithUTF8String:pathsNL] : @"";
  NSString *cacheRoot = cacheDir != NULL ? [[NSString alloc] initWithUTF8String:cacheDir] : @"";
  if (raw.length == 0) {
    SPLPostEvent(handler, "[]");
    return;
  }

  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    @autoreleasepool {
      NSFileManager *fm = [[NSFileManager alloc] init];
      NSString *artDir =
          cacheRoot.length > 0 ? [cacheRoot stringByAppendingPathComponent:@"art"] : @"";
      NSString *indexPath =
          cacheRoot.length > 0 ? [cacheRoot stringByAppendingPathComponent:@"index-v1.json"] : @"";
      if (cacheRoot.length > 0) {
        [fm createDirectoryAtPath:cacheRoot
            withIntermediateDirectories:YES
                             attributes:nil
                                  error:nil];
      }
      if (artDir.length > 0) {
        [fm createDirectoryAtPath:artDir withIntermediateDirectories:YES attributes:nil error:nil];
      }

      NSArray<NSDictionary *> *entries = CollectAudioEntries(raw, NO, 0, fm);
      if (entries.count == 0) {
        SPLPostEvent(handler, "[]");
        return;
      }

      NSDictionary *hits = LookupIndexHitsForEntries(indexPath, entries, fm);
      NSUInteger total = entries.count;
      NSMutableArray *results = [NSMutableArray arrayWithCapacity:total];
      NSMutableArray<NSNumber *> *missIndices = [[NSMutableArray alloc] init];

      for (NSUInteger i = 0; i < total; i++) {
        NSDictionary *meta = entries[i];
        NSDictionary *cached = hits[meta[@"path"]];
        if (cached != nil) {
          [results addObject:cached];
        } else {
          [results addObject:[NSNull null]];
          [missIndices addObject:@(i)];
        }
      }

      if (missIndices.count == 0) {
        PostJSONArrayEvent(handler, results);
        return;
      }

      NSMutableDictionary *updates = [NSMutableDictionary dictionaryWithCapacity:missIndices.count];
      __block os_unfair_lock lock = OS_UNFAIR_LOCK_INIT;
      __block _Atomic NSUInteger remaining = missIndices.count;
      NSOperationQueuePriority prio =
          (total <= 2) ? NSOperationQueuePriorityHigh : NSOperationQueuePriorityNormal;
      NSOperationQueue *queue = HydrationQueue();

      for (NSNumber *idxNum in missIndices) {
        NSUInteger origIdx = idxNum.unsignedIntegerValue;
        NSDictionary *meta = entries[origIdx];
        NSString *filePath = meta[@"path"];
        NSBlockOperation *op = [NSBlockOperation blockOperationWithBlock:^{
          @autoreleasepool {
            NSDictionary *track = InspectAudioFile(filePath, artDir);
            NSDictionary *entry =
                @{@"mtime" : meta[@"mtime"], @"size" : meta[@"size"], @"track" : track};
            os_unfair_lock_lock(&lock);
            results[origIdx] = track;
            updates[filePath] = entry;
            os_unfair_lock_unlock(&lock);
            if (atomic_fetch_sub(&remaining, 1) == 1) {
              MergeAndSchedulePersistIndex(indexPath, updates);
              PostJSONArrayEvent(handler, results);
            }
          }
        }];
        op.queuePriority = prio;
        [queue addOperation:op];
      }
    }
  });
}

static NSString *ReadBoundedLyricFile(NSString *lrcPath) {
  int fd = open(lrcPath.fileSystemRepresentation, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
  if (fd < 0) {
    return nil;
  }
  struct stat st;
  if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size <= 0 ||
      (uint64_t)st.st_size > kMaxLocalLrcBytes) {
    close(fd);
    return nil;
  }
  size_t total = (size_t)st.st_size;
  NSMutableData *data = [NSMutableData dataWithLength:total];
  if (data == nil) {
    close(fd);
    return nil;
  }
  uint8_t *buf = (uint8_t *)data.mutableBytes;
  size_t done = 0;
  while (done < total) {
    ssize_t n = read(fd, buf + done, total - done);
    if (n < 0) {
      if (errno == EINTR) {
        continue;
      }
      close(fd);
      return nil;
    }
    if (n == 0) {
      break;
    }
    done += (size_t)n;
  }
  close(fd);
  if (done == 0) {
    return nil;
  }
  data.length = done;
  NSString *text = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
  if (text == nil) {
    NSStringEncoding gb = CFStringConvertEncodingToNSStringEncoding(kCFStringEncodingGB_18030_2000);
    text = [[NSString alloc] initWithData:data encoding:gb];
  }
  return text;
}

void UNIReadLocalLyricAsync(const char *audioPath, uint64_t handler) {
  NSString *path = audioPath != NULL ? [[NSString alloc] initWithUTF8String:audioPath] : @"";
  if (path.length == 0) {
    SPLPostEvent(handler, "");
    return;
  }
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    @autoreleasepool {
      NSString *lrcPath =
          [[path stringByDeletingPathExtension] stringByAppendingPathExtension:@"lrc"];
      if (lrcPath != nil) {
        NSString *text = ReadBoundedLyricFile(lrcPath);
        if (text.length > 0) {
          SPLPostEvent(handler, text.UTF8String);
          return;
        }
      }
      if ([path.pathExtension.lowercaseString isEqualToString:@"flac"]) {
        NSString *flacLyric = @"";
        UNIFlacParseStatus status =
            UNIParseFlacFile(path, NULL, NULL, NULL, &flacLyric, NULL, NULL);
        if (status == UNIFlacParseStatusComplete || flacLyric.length > 0) {
          SPLPostEvent(handler, flacLyric.length > 0 ? flacLyric.UTF8String : "");
          return;
        }
      }
      AVURLAsset *asset = [AVURLAsset URLAssetWithURL:[NSURL fileURLWithPath:path]
                                              options:@{
                                                AVURLAssetPreferPreciseDurationAndTimingKey : @NO
                                              }];
      NSString *embedded = asset.lyrics;
      SPLPostEvent(handler, embedded.length > 0 ? embedded.UTF8String : "");
    }
  });
}
