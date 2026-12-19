#import "flac_parser.h"

#import <ImageIO/ImageIO.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static const uint32_t kMaxFlacMetadataBlocks = 4096U;
static const uint32_t kMaxVorbisBlockBytes = 4U * 1024U * 1024U;
static const uint32_t kMaxPictureBlockBytes = 32U * 1024U * 1024U;
static const uint64_t kMaxThumbSourcePixels = 64000000ULL;
static const double kMaxThumbSourceDim = 16384.0;

static uint32_t ReadBE32(const uint8_t *p) {
  return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static uint32_t ReadLE32(const uint8_t *p) {
  return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static BOOL PreadExact(int fd, void *buf, size_t count, off_t offset, off_t fileSize) {
  if (offset < 0 || offset > fileSize || count > (size_t)(fileSize - offset)) {
    return NO;
  }
  size_t done = 0;
  uint8_t *out = (uint8_t *)buf;
  while (done < count) {
    ssize_t n = pread(fd, out + done, count - done, offset + (off_t)done);
    if (n < 0) {
      if (errno == EINTR) {
        continue;
      }
      return NO;
    }
    if (n == 0) {
      return NO;
    }
    done += (size_t)n;
  }
  return YES;
}

static BOOL KeyEqAscii(const char *key, size_t keyLen, const char *lit) {
  size_t litLen = strlen(lit);
  return keyLen == litLen && strncasecmp(key, lit, litLen) == 0;
}

static BOOL SeekFlacMetadataStart(int fd, off_t fileSize, off_t *outOffset) {
  if (fileSize < 10) {
    return NO;
  }
  uint8_t head[10];
  if (!PreadExact(fd, head, sizeof(head), 0, fileSize)) {
    return NO;
  }
  off_t offset = 0;
  if (memcmp(head, "ID3", 3) == 0) {
    uint32_t id3Len = (((uint32_t)(head[6] & 0x7F)) << 21) | (((uint32_t)(head[7] & 0x7F)) << 14) |
                      (((uint32_t)(head[8] & 0x7F)) << 7) | ((uint32_t)(head[9] & 0x7F));
    off_t footer = (head[5] & 0x10) != 0 ? 10 : 0;
    offset = 10 + (off_t)id3Len + footer;
    uint8_t magic[4];
    if (!PreadExact(fd, magic, sizeof(magic), offset, fileSize) || memcmp(magic, "fLaC", 4) != 0) {
      return NO;
    }
  } else if (memcmp(head, "fLaC", 4) != 0) {
    return NO;
  }
  *outOffset = offset + 4;
  return YES;
}

static NSString *TrimmedUTF8Comment(const char *bytes, size_t len, NSCharacterSet *ws) {
  NSString *val = [[NSString alloc] initWithBytes:bytes length:len encoding:NSUTF8StringEncoding];
  return val != nil ? [val stringByTrimmingCharactersInSet:ws] : @"";
}

static void ParseVorbisComments(int fd, off_t offset, off_t fileSize, uint32_t len,
                                NSString **title, NSString **artist, NSString **album,
                                NSString **lyric, BOOL wantTitle, BOOL wantArtist, BOOL wantAlbum,
                                BOOL wantLyric) {
  uint8_t *buf = (uint8_t *)malloc(len);
  if (buf == NULL) {
    return;
  }
  if (!PreadExact(fd, buf, len, offset, fileSize)) {
    free(buf);
    return;
  }
  size_t pos = 0;
  uint32_t vendorLen = ReadLE32(buf + pos);
  pos += 4;
  if (vendorLen <= len - pos) {
    pos += vendorLen;
    if (pos + 4 <= len) {
      uint32_t commentCount = ReadLE32(buf + pos);
      pos += 4;
      NSCharacterSet *ws = nil;
      for (uint32_t i = 0; i < commentCount && pos + 4 <= len; i++) {
        uint32_t cLen = ReadLE32(buf + pos);
        pos += 4;
        if (cLen > len - pos) {
          break;
        }
        const char *entry = (const char *)(buf + pos);
        const char *eq = memchr(entry, '=', cLen);
        if (eq != NULL) {
          size_t kLen = (size_t)(eq - entry);
          size_t vLen = (size_t)cLen - kLen - 1;
          if (vLen > 0) {
            NSString *__autoreleasing *dst = NULL;
            if (wantTitle && (*title).length == 0 && KeyEqAscii(entry, kLen, "TITLE")) {
              dst = title;
            } else if (wantArtist && (*artist).length == 0 && KeyEqAscii(entry, kLen, "ARTIST")) {
              dst = artist;
            } else if (wantAlbum && (*album).length == 0 && KeyEqAscii(entry, kLen, "ALBUM")) {
              dst = album;
            } else if (wantLyric && (*lyric).length == 0 &&
                       (KeyEqAscii(entry, kLen, "LYRICS") ||
                        KeyEqAscii(entry, kLen, "UNSYNCEDLYRICS"))) {
              dst = lyric;
            }
            if (dst != NULL) {
              if (ws == nil) {
                ws = [NSCharacterSet whitespaceAndNewlineCharacterSet];
              }
              NSString *trimmed = TrimmedUTF8Comment(eq + 1, vLen, ws);
              if (trimmed.length > 0) {
                *dst = trimmed;
                if ((!wantTitle || (*title).length > 0) && (!wantArtist || (*artist).length > 0) &&
                    (!wantAlbum || (*album).length > 0) && (!wantLyric || (*lyric).length > 0)) {
                  break;
                }
              }
            }
          }
        }
        pos += cLen;
      }
    }
  }
  free(buf);
}

static void ParsePictureBlock(int fd, off_t offset, off_t fileSize, uint32_t len, NSData **artData,
                              BOOL *hasFrontCover) {
  uint8_t head[8];
  if (!PreadExact(fd, head, sizeof(head), offset, fileSize)) {
    return;
  }
  uint32_t picType = ReadBE32(head);
  if (*artData != nil && picType != 3) {
    return;
  }
  uint32_t mimeLen = ReadBE32(head + 4);
  if (mimeLen > len - 32) {
    return;
  }
  uint8_t descHdr[4];
  off_t descOffset = offset + 8 + (off_t)mimeLen;
  if (!PreadExact(fd, descHdr, sizeof(descHdr), descOffset, fileSize)) {
    return;
  }
  uint32_t descLen = ReadBE32(descHdr);
  if (descLen > len - 32 - mimeLen) {
    return;
  }
  uint8_t tailHdr[20];
  off_t tailOffset = descOffset + 4 + (off_t)descLen;
  if (!PreadExact(fd, tailHdr, sizeof(tailHdr), tailOffset, fileSize)) {
    return;
  }
  uint32_t dataLen = ReadBE32(tailHdr + 16);
  if (dataLen == 0 || dataLen > len - 32 - mimeLen - descLen) {
    return;
  }
  NSMutableData *data = [NSMutableData dataWithLength:dataLen];
  if (data == nil) {
    return;
  }
  if (!PreadExact(fd, data.mutableBytes, dataLen, tailOffset + 20, fileSize)) {
    return;
  }
  *artData = data;
  if (picType == 3) {
    *hasFrontCover = YES;
  }
}

// Parse FLAC metadata headers directly via pread to avoid AVURLAsset container seektable stalls
UNIFlacParseStatus UNIParseFlacFile(NSString *filePath, NSString **outTitle, NSString **outArtist,
                                    NSString **outAlbum, NSString **outLyric, NSData **outArtData,
                                    NSInteger *outDuration) {
  if (filePath.length == 0) {
    return UNIFlacParseStatusNotFlac;
  }
  int fd = open(filePath.fileSystemRepresentation, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
  if (fd < 0) {
    return UNIFlacParseStatusNotFlac;
  }
  struct stat st;
  if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size <= 0) {
    close(fd);
    return UNIFlacParseStatusNotFlac;
  }
  off_t fileSize = st.st_size;
  off_t offset = 0;
  if (!SeekFlacMetadataStart(fd, fileSize, &offset)) {
    close(fd);
    return UNIFlacParseStatusNotFlac;
  }

  NSString *title = @"";
  NSString *artist = @"";
  NSString *album = @"";
  NSString *lyric = @"";
  NSData *artData = nil;
  BOOL hasFrontCover = NO;
  BOOL sawStreamInfo = NO;
  BOOL wantTags = (outTitle != NULL || outArtist != NULL || outAlbum != NULL || outLyric != NULL);
  BOOL incomplete = NO;
  BOOL reachedEnd = NO;
  NSInteger duration = 0;

  for (uint32_t blockIdx = 0; blockIdx < kMaxFlacMetadataBlocks; blockIdx++) {
    uint8_t hdr[4];
    if (!PreadExact(fd, hdr, sizeof(hdr), offset, fileSize)) {
      incomplete = YES;
      break;
    }
    offset += 4;
    BOOL isLast = (hdr[0] & 0x80) != 0;
    uint8_t type = hdr[0] & 0x7F;
    uint32_t len = ((uint32_t)hdr[1] << 16) | ((uint32_t)hdr[2] << 8) | (uint32_t)hdr[3];
    if ((uint64_t)len > (uint64_t)(fileSize - offset)) {
      incomplete = YES;
      break;
    }

    if (type == 0 && len >= 34) {
      sawStreamInfo = YES;
      if (outDuration != NULL) {
        uint8_t si[34];
        if (!PreadExact(fd, si, sizeof(si), offset, fileSize)) {
          incomplete = YES;
          break;
        }
        uint32_t sampleRate =
            ((uint32_t)si[10] << 12) | ((uint32_t)si[11] << 4) | ((uint32_t)(si[12] >> 4));
        uint64_t totalSamples = (((uint64_t)(si[13] & 0x0F)) << 32) | ((uint64_t)si[14] << 24) |
                                ((uint64_t)si[15] << 16) | ((uint64_t)si[16] << 8) |
                                (uint64_t)si[17];
        duration =
            sampleRate > 0 ? (NSInteger)llround((double)totalSamples / (double)sampleRate) : 0;
      }
    } else if (type == 4 && wantTags) {
      if (len > kMaxVorbisBlockBytes) {
        incomplete = YES;
      } else if (len >= 8) {
        ParseVorbisComments(fd, offset, fileSize, len, &title, &artist, &album, &lyric,
                            outTitle != NULL, outArtist != NULL, outAlbum != NULL,
                            outLyric != NULL);
      }
    } else if (type == 6 && outArtData != NULL && !hasFrontCover) {
      if (len > kMaxPictureBlockBytes) {
        incomplete = YES;
      } else if (len >= 32) {
        ParsePictureBlock(fd, offset, fileSize, len, &artData, &hasFrontCover);
      }
    }

    offset += (off_t)len;
    if (isLast || type == 127) {
      reachedEnd = YES;
      break;
    }
    BOOL doneDuration = (outDuration == NULL || sawStreamInfo);
    BOOL doneTitle = (outTitle == NULL || title.length > 0);
    BOOL doneArtist = (outArtist == NULL || artist.length > 0);
    BOOL doneAlbum = (outAlbum == NULL || album.length > 0);
    BOOL doneLyric = (outLyric == NULL || lyric.length > 0);
    BOOL doneArt = (outArtData == NULL || hasFrontCover);
    if (doneDuration && doneTitle && doneArtist && doneAlbum && doneLyric && doneArt) {
      reachedEnd = YES;
      break;
    }
  }

  close(fd);
  if (!reachedEnd) {
    incomplete = YES;
  }
  if (outTitle != NULL) {
    *outTitle = title;
  }
  if (outArtist != NULL) {
    *outArtist = artist;
  }
  if (outAlbum != NULL) {
    *outAlbum = album;
  }
  if (outLyric != NULL) {
    *outLyric = lyric;
  }
  if (outArtData != NULL) {
    *outArtData = artData;
  }
  if (outDuration != NULL) {
    *outDuration = duration;
  }
  return incomplete ? UNIFlacParseStatusIncomplete : UNIFlacParseStatusComplete;
}

static BOOL ImageSourceWithinDimensionBounds(CGImageSourceRef src) {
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
  if (!isfinite(w) || !isfinite(h) || w <= 0.0 || h <= 0.0 || w > kMaxThumbSourceDim ||
      h > kMaxThumbSourceDim) {
    return NO;
  }
  return ((uint64_t)w * (uint64_t)h) <= kMaxThumbSourcePixels;
}

BOOL UNISaveArtworkThumbnail(NSData *artData, NSString *artPath) {
  if (artData.length == 0 || artPath.length == 0) {
    return NO;
  }
  NSDictionary *srcOpts = @{(id)kCGImageSourceShouldCache : @NO};
  CGImageSourceRef src =
      CGImageSourceCreateWithData((__bridge CFDataRef)artData, (__bridge CFDictionaryRef)srcOpts);
  if (src == NULL) {
    return NO;
  }
  if (CGImageSourceGetCount(src) == 0 || !ImageSourceWithinDimensionBounds(src)) {
    CFRelease(src);
    return NO;
  }
  NSDictionary *thumbOpts = @{
    (id)kCGImageSourceCreateThumbnailFromImageAlways : @YES,
    (id)kCGImageSourceCreateThumbnailWithTransform : @YES,
    (id)kCGImageSourceThumbnailMaxPixelSize : @240,
    (id)kCGImageSourceShouldCache : @NO,
  };
  CGImageRef thumb =
      CGImageSourceCreateThumbnailAtIndex(src, 0, (__bridge CFDictionaryRef)thumbOpts);
  CFRelease(src);
  if (thumb == NULL) {
    return NO;
  }
  NSMutableData *encoded = [[NSMutableData alloc] init];
  CGImageDestinationRef dst = CGImageDestinationCreateWithData(
      (__bridge CFMutableDataRef)encoded, (__bridge CFStringRef)UTTypeJPEG.identifier, 1, NULL);
  if (dst == NULL) {
    CGImageRelease(thumb);
    return NO;
  }
  NSDictionary *encOpts = @{(id)kCGImageDestinationLossyCompressionQuality : @0.82};
  CGImageDestinationAddImage(dst, thumb, (__bridge CFDictionaryRef)encOpts);
  BOOL finalized = CGImageDestinationFinalize(dst);
  CFRelease(dst);
  CGImageRelease(thumb);
  if (!finalized || encoded.length == 0) {
    return NO;
  }
  return [encoded writeToFile:artPath atomically:YES];
}

void UNIExtractStemFallback(NSString *filePath, NSString **ioTitle, NSString **ioArtist) {
  if (ioTitle != NULL && (*ioTitle).length > 0) {
    return;
  }
  NSString *stem = [filePath.lastPathComponent stringByDeletingPathExtension];
  NSRange sep = [stem rangeOfString:@" - "];
  if (sep.location != NSNotFound) {
    NSCharacterSet *ws = [NSCharacterSet whitespaceCharacterSet];
    NSString *lhs = [[stem substringToIndex:sep.location] stringByTrimmingCharactersInSet:ws];
    NSString *rhs =
        [[stem substringFromIndex:sep.location + sep.length] stringByTrimmingCharactersInSet:ws];
    if (ioArtist != NULL && (*ioArtist).length == 0 && lhs.length > 0) {
      *ioArtist = lhs;
    }
    if (ioTitle != NULL) {
      *ioTitle = rhs.length > 0 ? rhs : stem;
    }
  } else if (ioTitle != NULL) {
    *ioTitle = stem;
  }
}
