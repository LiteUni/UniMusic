#import "motion.h"
#import "sapling_internal.h"

#include <math.h>

#import <ImageIO/ImageIO.h>

@interface SaplingImageView : NSImageView
@property(nonatomic, assign) double targetSizePt;
@property(nonatomic, copy) NSString *placeholderSymbol;
@property(nonatomic, copy) NSString *currentURL;
@property(nonatomic, strong) NSURLSessionDataTask *activeTask;
@end

@implementation SaplingImageView
- (void)dealloc {
  [_activeTask cancel];
  _activeTask = nil;
}
@end

static NSCache<NSString *, NSImage *> *ImageCache(void) {
  static NSCache<NSString *, NSImage *> *cache = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    cache = [[NSCache alloc] init];
    cache.countLimit = 512;
  });
  return cache;
}

static NSImage *DecodeThumbnailFromSource(CGImageSourceRef src, CGFloat maxPx) {
  if (src == NULL) {
    return nil;
  }
  NSDictionary *opts = @{
    (id)kCGImageSourceCreateThumbnailFromImageAlways : @YES,
    (id)kCGImageSourceCreateThumbnailWithTransform : @YES,
    (id)kCGImageSourceThumbnailMaxPixelSize : @(maxPx),
  };
  CGImageRef cgImg = CGImageSourceCreateThumbnailAtIndex(src, 0, (__bridge CFDictionaryRef)opts);
  if (cgImg == NULL) {
    return nil;
  }
  NSImage *img = [[NSImage alloc] initWithCGImage:cgImg size:NSZeroSize];
  CGImageRelease(cgImg);
  return img;
}

static NSImage *DecodeThumbnailURL(NSURL *url, CGFloat maxPx) {
  CGImageSourceRef src = CGImageSourceCreateWithURL((__bridge CFURLRef)url, NULL);
  if (src == NULL) {
    return nil;
  }
  NSImage *img = DecodeThumbnailFromSource(src, maxPx);
  CFRelease(src);
  return img;
}

static NSImage *DecodeThumbnailData(NSData *data, CGFloat maxPx) {
  CGImageSourceRef src = CGImageSourceCreateWithData((__bridge CFDataRef)data, NULL);
  if (src == NULL) {
    return nil;
  }
  NSImage *img = DecodeThumbnailFromSource(src, maxPx);
  CFRelease(src);
  return img;
}

static NSImage *PlaceholderImageForView(SaplingImageView *view) {
  if (view.placeholderSymbol.length == 0) {
    return nil;
  }
  return [NSImage imageWithSystemSymbolName:view.placeholderSymbol accessibilityDescription:nil];
}

static void CacheAndApplyImage(__weak SaplingImageView *weakView, NSString *urlStr,
                               NSString *cacheKey, NSImage *decoded) {
  if (decoded == nil) {
    return;
  }
  [ImageCache() setObject:decoded forKey:cacheKey];
  dispatch_async(dispatch_get_main_queue(), ^{
    SaplingImageView *view = weakView;
    if (view == nil) {
      return;
    }
    if ([view.currentURL isEqualToString:urlStr]) {
      if (SPLViewEffectivelyVisible(view) && !SPLReduceMotion() &&
          !SPLViewInActivelyScrollingList(view) && view.layer != nil) {
        CATransition *fade = [CATransition animation];
        fade.type = kCATransitionFade;
        fade.duration = kSaplingMotionModerateExit;
        fade.timingFunction = SPLEaseEnter();
        [view.layer addAnimation:fade forKey:@"saplingImageFade"];
      }
      view.image = decoded;
    }
  });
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
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingImageView class]]) {
    return;
  }
  SaplingImageView *imgView = (SaplingImageView *)obj;
  NSString *prevUrl = imgView.currentURL;
  NSString *urlStr = SPLStringFromUTF8(url);
  if ([prevUrl isEqualToString:urlStr] && (imgView.image != nil || imgView.activeTask != nil)) {
    return;
  }
  if (imgView.activeTask != nil) {
    [imgView.activeTask cancel];
    imgView.activeTask = nil;
  }
  imgView.layer.backgroundColor =
      [NSColor.quaternaryLabelColor colorWithAlphaComponent:0.25].CGColor;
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
    if (prevUrl != nil && ![prevUrl isEqualToString:urlStr] && SPLViewEffectivelyVisible(imgView) &&
        !SPLReduceMotion() && !SPLViewInActivelyScrollingList(imgView) && imgView.layer != nil) {
      CATransition *fade = [CATransition animation];
      fade.type = kCATransitionFade;
      fade.duration = kSaplingMotionModerateExit;
      fade.timingFunction = SPLEaseEnter();
      [imgView.layer addAnimation:fade forKey:@"saplingImageFade"];
    }
    imgView.image = cached;
    return;
  }

  NSString *localPath = nil;
  if ([urlStr hasPrefix:@"/"]) {
    localPath = urlStr;
  } else if ([urlStr hasPrefix:@"file://"]) {
    NSString *urlPath = [NSURL URLWithString:urlStr].path;
    localPath = urlPath != nil ? urlPath : [urlStr substringFromIndex:7];
  }
  if (localPath.length > 0) {
    imgView.image = PlaceholderImageForView(imgView);
    NSURL *fileURL = [NSURL fileURLWithPath:localPath];
    __weak SaplingImageView *weakView = imgView;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
      SaplingImageView *strongView = weakView;
      if (strongView == nil || ![strongView.currentURL isEqualToString:urlStr]) {
        return;
      }
      NSImage *decoded = DecodeThumbnailURL(fileURL, maxPx);
      if (decoded == nil) {
        decoded = [[NSImage alloc] initWithContentsOfFile:localPath];
      }
      CacheAndApplyImage(weakView, urlStr, cacheKey, decoded);
    });
    return;
  }

  NSURL *nsurl = [NSURL URLWithString:urlStr];
  if (nsurl == nil) {
    imgView.image = PlaceholderImageForView(imgView);
    return;
  }
  imgView.image = PlaceholderImageForView(imgView);
  __weak SaplingImageView *weakView = imgView;
  NSURLSessionDataTask *task = [[NSURLSession sharedSession]
        dataTaskWithURL:nsurl
      completionHandler:^(NSData *data, NSURLResponse *resp, NSError *err) {
        (void)resp;
        if (err != nil || data == nil) {
          return;
        }
        SaplingImageView *strongView = weakView;
        if (strongView == nil || ![strongView.currentURL isEqualToString:urlStr]) {
          return;
        }
        NSImage *decoded = DecodeThumbnailData(data, maxPx);
        if (decoded == nil) {
          decoded = [[NSImage alloc] initWithData:data];
        }
        CacheAndApplyImage(weakView, urlStr, cacheKey, decoded);
      }];
  imgView.activeTask = task;
  [task resume];
}

void SPLImageSetSymbol(int64_t handle, const char *symbolName) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingImageView class]]) {
    return;
  }
  SaplingImageView *imgView = (SaplingImageView *)obj;
  if (imgView.activeTask != nil) {
    [imgView.activeTask cancel];
    imgView.activeTask = nil;
  }
  imgView.currentURL = nil;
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
