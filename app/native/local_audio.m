#import "unimusic_app.h"

#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#include <math.h>
#import <os/lock.h>
#include <stdatomic.h>

#import "flac_parser.h"
#import "sapling_bridge.h"

static _Atomic uint64_t gScanSeq = 0;
static NSString *gIndexPath = nil;
static NSMutableDictionary *gIndexDict = nil;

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
    parsedFast = UNIParseFlacFile(filePath, &title, &artist, &album, NULL,
                                  artCacheDir.length > 0 ? &artData : NULL, &durInt);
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

static NSMutableDictionary *EnsureIndexLoadedLocked(NSString *indexPath) {
  if (indexPath.length == 0) {
    return nil;
  }
  if (gIndexDict == nil || ![gIndexPath isEqualToString:indexPath]) {
    gIndexPath = [indexPath copy];
    gIndexDict = [[NSMutableDictionary alloc] init];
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

static NSDictionary *SnapshotIndexForCache(NSString *indexPath) {
  if (indexPath.length == 0) {
    return @{};
  }
  __block NSDictionary *snap = @{};
  dispatch_sync(CacheIndexQueue(), ^{
    NSMutableDictionary *dict = EnsureIndexLoadedLocked(indexPath);
    snap = dict != nil ? [dict copy] : @{};
  });
  return snap;
}

static void MergeAndPersistIndex(NSString *indexPath, NSDictionary *updates) {
  if (indexPath.length == 0 || updates.count == 0) {
    return;
  }
  dispatch_sync(CacheIndexQueue(), ^{
    NSMutableDictionary *dict = EnsureIndexLoadedLocked(indexPath);
    if (dict == nil) {
      return;
    }
    [dict addEntriesFromDictionary:updates];
    NSData *idxData = [NSJSONSerialization dataWithJSONObject:dict options:0 error:nil];
    if (idxData != nil) {
      [idxData writeToFile:indexPath atomically:YES];
    }
  });
}

static NSDictionary *CachedTrackIfValid(NSDictionary *prevIndex, NSString *stdPath, int64_t mtimeMs,
                                        int64_t sizeBytes, NSFileManager *fm) {
  id rawEntry = prevIndex[stdPath];
  if (![rawEntry isKindOfClass:[NSDictionary class]]) {
    return nil;
  }
  NSDictionary *cached = (NSDictionary *)rawEntry;
  NSNumber *cm = cached[@"mtime"];
  NSNumber *cs = cached[@"size"];
  id rawTrack = cached[@"track"];
  if (cm == nil || cs == nil || ![rawTrack isKindOfClass:[NSDictionary class]] ||
      cm.longLongValue != mtimeMs || cs.longLongValue != sizeBytes) {
    return nil;
  }
  NSDictionary *track = (NSDictionary *)rawTrack;
  NSString *art = track[@"artwork"];
  if (art.length > 0 && ![fm fileExistsAtPath:art]) {
    return nil;
  }
  return track;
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
      NSDictionary *prevIndex = SnapshotIndexForCache(indexPath);

      NSArray<NSDictionary *> *entries = CollectAudioEntries(raw, YES, mySeq, fm);
      if (entries == nil || atomic_load(&gScanSeq) != mySeq) {
        return;
      }

      NSMutableArray *results = [NSMutableArray arrayWithCapacity:entries.count];
      for (NSDictionary *meta in entries) {
        NSString *stdPath = meta[@"path"];
        NSDictionary *cached = CachedTrackIfValid(
            prevIndex, stdPath, [meta[@"mtime"] longLongValue], [meta[@"size"] longLongValue], fm);
        [results addObject:(cached != nil ? cached : SkeletonTrackForPath(stdPath))];
      }

      NSData *json = [NSJSONSerialization dataWithJSONObject:results options:0 error:nil];
      NSString *out =
          json != nil ? [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding] : @"[]";
      SPLPostEvent(handler, out != nil ? out.UTF8String : "[]");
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

      NSDictionary *prevIndex = SnapshotIndexForCache(indexPath);
      NSUInteger total = entries.count;
      NSMutableArray *results = [NSMutableArray arrayWithCapacity:total];
      for (NSUInteger i = 0; i < total; i++) {
        [results addObject:[NSNull null]];
      }
      NSMutableArray<NSNumber *> *missIndices = [[NSMutableArray alloc] init];

      for (NSUInteger i = 0; i < total; i++) {
        NSDictionary *meta = entries[i];
        NSDictionary *cached =
            CachedTrackIfValid(prevIndex, meta[@"path"], [meta[@"mtime"] longLongValue],
                               [meta[@"size"] longLongValue], fm);
        if (cached != nil) {
          results[i] = cached;
        } else {
          [missIndices addObject:@(i)];
        }
      }

      if (missIndices.count > 0) {
        NSMutableDictionary *updates =
            [NSMutableDictionary dictionaryWithCapacity:missIndices.count];
        __block os_unfair_lock lock = OS_UNFAIR_LOCK_INIT;
        dispatch_apply(
            missIndices.count, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t k) {
              @autoreleasepool {
                NSUInteger origIdx = missIndices[k].unsignedIntegerValue;
                NSDictionary *meta = entries[origIdx];
                NSString *filePath = meta[@"path"];
                NSDictionary *track = InspectAudioFile(filePath, artDir);
                NSDictionary *entry =
                    @{@"mtime" : meta[@"mtime"], @"size" : meta[@"size"], @"track" : track};
                os_unfair_lock_lock(&lock);
                results[origIdx] = track;
                updates[filePath] = entry;
                os_unfair_lock_unlock(&lock);
              }
            });
        MergeAndPersistIndex(indexPath, updates);
      }

      NSMutableArray *cleanResults = [NSMutableArray arrayWithCapacity:total];
      for (id item in results) {
        if ([item isKindOfClass:[NSDictionary class]]) {
          [cleanResults addObject:item];
        }
      }
      NSData *json = [NSJSONSerialization dataWithJSONObject:cleanResults options:0 error:nil];
      NSString *out =
          json != nil ? [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding] : @"[]";
      SPLPostEvent(handler, out != nil ? out.UTF8String : "[]");
    }
  });
}

void UNIReadLocalLyricAsync(const char *audioPath, uint64_t handler) {
  NSString *path = audioPath != NULL ? [[NSString alloc] initWithUTF8String:audioPath] : @"";
  if (path.length == 0) {
    SPLPostEvent(handler, "");
    return;
  }
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    @autoreleasepool {
      NSFileManager *fm = [[NSFileManager alloc] init];
      NSString *lrcPath =
          [[path stringByDeletingPathExtension] stringByAppendingPathExtension:@"lrc"];
      if (lrcPath != nil && [fm fileExistsAtPath:lrcPath]) {
        NSString *text = [NSString stringWithContentsOfFile:lrcPath
                                                   encoding:NSUTF8StringEncoding
                                                      error:nil];
        if (text == nil) {
          NSStringEncoding gb =
              CFStringConvertEncodingToNSStringEncoding(kCFStringEncodingGB_18030_2000);
          text = [NSString stringWithContentsOfFile:lrcPath encoding:gb error:nil];
        }
        if (text.length > 0) {
          SPLPostEvent(handler, text.UTF8String);
          return;
        }
      }
      if ([path.pathExtension.lowercaseString isEqualToString:@"flac"]) {
        NSString *flacLyric = @"";
        if (UNIParseFlacFile(path, NULL, NULL, NULL, &flacLyric, NULL, NULL) &&
            flacLyric.length > 0) {
          SPLPostEvent(handler, flacLyric.UTF8String);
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
