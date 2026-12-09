#import "flac_parser.h"

#import <ImageIO/ImageIO.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <fcntl.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static uint32_t ReadBE32(const uint8_t *p) {
  return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static uint32_t ReadLE32(const uint8_t *p) {
  return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static BOOL PreadExact(int fd, void *buf, size_t count, off_t offset) {
  size_t done = 0;
  uint8_t *out = (uint8_t *)buf;
  while (done < count) {
    ssize_t n = pread(fd, out + done, count - done, offset + (off_t)done);
    if (n <= 0) {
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

static BOOL SeekFlacMetadataStart(int fd, off_t *outOffset) {
  off_t offset = 0;
  uint8_t magic[4];
  if (!PreadExact(fd, magic, 4, offset)) {
    return NO;
  }
  if (memcmp(magic, "ID3", 3) == 0) {
    uint8_t id3[10];
    if (!PreadExact(fd, id3, 10, 0)) {
      return NO;
    }
    uint32_t id3Len = (((uint32_t)(id3[6] & 0x7F)) << 21) | (((uint32_t)(id3[7] & 0x7F)) << 14) |
                      (((uint32_t)(id3[8] & 0x7F)) << 7) | ((uint32_t)(id3[9] & 0x7F));
    offset = 10 + (off_t)id3Len;
    if (!PreadExact(fd, magic, 4, offset)) {
      return NO;
    }
  }
  if (memcmp(magic, "fLaC", 4) != 0) {
    return NO;
  }
  *outOffset = offset + 4;
  return YES;
}

static void ParseVorbisComments(int fd, off_t offset, uint32_t len, NSString **title,
                                NSString **artist, NSString **album, NSString **lyric,
                                BOOL wantTitle, BOOL wantArtist, BOOL wantAlbum, BOOL wantLyric) {
  uint8_t *buf = (uint8_t *)malloc(len);
  if (buf == NULL) {
    return;
  }
  if (!PreadExact(fd, buf, len, offset)) {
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
      NSCharacterSet *ws = [NSCharacterSet whitespaceAndNewlineCharacterSet];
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
            NSString *val = [[NSString alloc] initWithBytes:eq + 1
                                                     length:vLen
                                                   encoding:NSUTF8StringEncoding];
            NSString *trimmed = [val stringByTrimmingCharactersInSet:ws];
            if (trimmed.length > 0) {
              if (wantTitle && (*title).length == 0 && KeyEqAscii(entry, kLen, "TITLE")) {
                *title = trimmed;
              } else if (wantArtist && (*artist).length == 0 && KeyEqAscii(entry, kLen, "ARTIST")) {
                *artist = trimmed;
              } else if (wantAlbum && (*album).length == 0 && KeyEqAscii(entry, kLen, "ALBUM")) {
                *album = trimmed;
              } else if (wantLyric && (*lyric).length == 0 &&
                         (KeyEqAscii(entry, kLen, "LYRICS") ||
                          KeyEqAscii(entry, kLen, "UNSYNCEDLYRICS"))) {
                *lyric = trimmed;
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

static void ParsePictureBlock(int fd, off_t offset, uint32_t len, NSData **artData,
                              BOOL *hasFrontCover) {
  uint8_t *buf = (uint8_t *)malloc(len);
  if (buf == NULL) {
    return;
  }
  if (!PreadExact(fd, buf, len, offset)) {
    free(buf);
    return;
  }
  size_t pos = 0;
  uint32_t picType = ReadBE32(buf + pos);
  pos += 4;
  uint32_t mimeLen = ReadBE32(buf + pos);
  pos += 4;
  if (mimeLen <= len - pos) {
    pos += mimeLen;
    if (pos + 4 <= len) {
      uint32_t descLen = ReadBE32(buf + pos);
      pos += 4;
      if (descLen <= len - pos && pos + descLen + 20 <= len) {
        pos += descLen + 16;
        uint32_t dataLen = ReadBE32(buf + pos);
        pos += 4;
        if (dataLen > 0 && dataLen <= len - pos) {
          *artData = [NSData dataWithBytes:buf + pos length:dataLen];
          if (picType == 3) {
            *hasFrontCover = YES;
          }
        }
      }
    }
  }
  free(buf);
}

// Parse FLAC metadata headers directly via pread to avoid AVURLAsset container seektable stalls
BOOL UNIParseFlacFile(NSString *filePath, NSString **outTitle, NSString **outArtist,
                      NSString **outAlbum, NSString **outLyric, NSData **outArtData,
                      NSInteger *outDuration) {
  int fd = open(filePath.fileSystemRepresentation, O_RDONLY);
  if (fd < 0) {
    return NO;
  }
  off_t offset = 0;
  if (!SeekFlacMetadataStart(fd, &offset)) {
    close(fd);
    return NO;
  }

  NSString *title = @"";
  NSString *artist = @"";
  NSString *album = @"";
  NSString *lyric = @"";
  NSData *artData = nil;
  BOOL hasFrontCover = NO;
  NSInteger duration = 0;

  while (1) {
    uint8_t hdr[4];
    if (!PreadExact(fd, hdr, 4, offset)) {
      break;
    }
    offset += 4;
    BOOL isLast = (hdr[0] & 0x80) != 0;
    uint8_t type = hdr[0] & 0x7F;
    uint32_t len = ((uint32_t)hdr[1] << 16) | ((uint32_t)hdr[2] << 8) | (uint32_t)hdr[3];

    if (type == 0 && outDuration != NULL && len >= 34) {
      uint8_t si[34];
      if (!PreadExact(fd, si, 34, offset)) {
        break;
      }
      uint32_t sampleRate =
          ((uint32_t)si[10] << 12) | ((uint32_t)si[11] << 4) | ((uint32_t)(si[12] >> 4));
      uint64_t totalSamples = (((uint64_t)(si[13] & 0x0F)) << 32) | ((uint64_t)si[14] << 24) |
                              ((uint64_t)si[15] << 16) | ((uint64_t)si[16] << 8) | (uint64_t)si[17];
      duration = sampleRate > 0 ? (NSInteger)llround((double)totalSamples / (double)sampleRate) : 0;
    } else if (type == 4 && len >= 8 && len <= 4U * 1024U * 1024U) {
      ParseVorbisComments(fd, offset, len, &title, &artist, &album, &lyric, outTitle != NULL,
                          outArtist != NULL, outAlbum != NULL, outLyric != NULL);
    } else if (type == 6 && outArtData != NULL && !hasFrontCover && len >= 32 &&
               len <= 32U * 1024U * 1024U) {
      ParsePictureBlock(fd, offset, len, &artData, &hasFrontCover);
    }

    offset += (off_t)len;
    if (isLast || type == 127) {
      break;
    }
    if (outTitle == NULL && outArtist == NULL && outAlbum == NULL && outArtData == NULL &&
        outDuration == NULL && outLyric != NULL && lyric.length > 0) {
      break;
    }
  }

  close(fd);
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
  return YES;
}

BOOL UNISaveArtworkThumbnail(NSData *artData, NSString *artPath) {
  if (artData.length == 0 || artPath.length == 0) {
    return NO;
  }
  CGImageSourceRef src = CGImageSourceCreateWithData((__bridge CFDataRef)artData, NULL);
  if (src != NULL) {
    NSDictionary *thumbOpts = @{
      (id)kCGImageSourceCreateThumbnailFromImageAlways : @YES,
      (id)kCGImageSourceCreateThumbnailWithTransform : @YES,
      (id)kCGImageSourceThumbnailMaxPixelSize : @240,
    };
    CGImageRef thumb =
        CGImageSourceCreateThumbnailAtIndex(src, 0, (__bridge CFDictionaryRef)thumbOpts);
    CFRelease(src);
    if (thumb != NULL) {
      NSMutableData *encoded = [[NSMutableData alloc] init];
      CGImageDestinationRef dst = CGImageDestinationCreateWithData(
          (__bridge CFMutableDataRef)encoded, (__bridge CFStringRef)UTTypeJPEG.identifier, 1, NULL);
      if (dst != NULL) {
        NSDictionary *encOpts = @{(id)kCGImageDestinationLossyCompressionQuality : @0.82};
        CGImageDestinationAddImage(dst, thumb, (__bridge CFDictionaryRef)encOpts);
        BOOL finalized = CGImageDestinationFinalize(dst);
        CFRelease(dst);
        CGImageRelease(thumb);
        if (finalized && encoded.length > 0) {
          return [encoded writeToFile:artPath atomically:YES];
        }
      } else {
        CGImageRelease(thumb);
      }
    }
  }
  return [artData writeToFile:artPath atomically:YES];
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
