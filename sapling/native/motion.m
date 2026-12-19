#import "motion.h"

#include <math.h>
#include <stddef.h>

static const char kSaplingClosingStorage = 0;
const void *const kSaplingClosingKey = &kSaplingClosingStorage;

BOOL SPLReduceMotion(void) {
  return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion];
}

BOOL SPLViewEffectivelyVisible(NSView *view) {
  if (view == nil || view.window == nil || !view.window.isVisible) {
    return NO;
  }
  for (NSView *cur = view; cur != nil; cur = cur.superview) {
    if (cur.hidden || cur.alphaValue < 0.05) {
      return NO;
    }
    if (cur.wantsLayer && cur.layer != nil && cur.layer.opacity < 0.05F) {
      return NO;
    }
  }
  return YES;
}

CGFloat SPLLayerDy(CALayer *layer, CGFloat dyDown) {
  return (layer != nil && layer.geometryFlipped) ? dyDown : -dyDown;
}

CGFloat SPLSuperviewDy(NSView *view, CGFloat dyDown) {
  return (view != nil && view.superview != nil && view.superview.isFlipped) ? dyDown : -dyDown;
}

CATransform3D SPLCenteredTransform(CGRect bounds, CGFloat scale, CGFloat tx, CGFloat ty) {
  CGFloat cx = CGRectGetMidX(bounds);
  CGFloat cy = CGRectGetMidY(bounds);
  CATransform3D t = CATransform3DMakeTranslation(cx + tx, cy + ty, 0.0);
  t = CATransform3DScale(t, scale, scale, 1.0);
  return CATransform3DTranslate(t, -cx, -cy, 0.0);
}

CAMediaTimingFunction *SPLEaseEnter(void) {
  return [CAMediaTimingFunction functionWithControlPoints:0.23F:1.0F:0.32F:1.0F];
}

CAMediaTimingFunction *SPLEaseExit(void) {
  return [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseInEaseOut];
}

CAMediaTimingFunction *SPLEaseStandard(void) {
  return [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionDefault];
}

CASpringAnimation *SPLSpringAnimation(NSString *keyPath, id fromValue, id toValue,
                                      NSTimeInterval perceptualDuration, CGFloat bounce) {
  CASpringAnimation *anim = [[CASpringAnimation alloc] initWithPerceptualDuration:perceptualDuration
                                                                           bounce:bounce];
  anim.keyPath = keyPath;
  anim.fromValue = fromValue;
  anim.toValue = toValue;
  anim.duration = anim.settlingDuration;
  return anim;
}

static CAAnimation *BuildValueAnimation(NSString *keyPath, id fromValue, id toValue,
                                        NSTimeInterval duration, CGFloat bounce, BOOL isExit) {
  if (isExit || bounce <= 0.001) {
    CABasicAnimation *basic = [CABasicAnimation animationWithKeyPath:keyPath];
    basic.fromValue = fromValue;
    basic.toValue = toValue;
    basic.duration = duration;
    basic.timingFunction = isExit ? SPLEaseExit() : SPLEaseEnter();
    return basic;
  }
  return SPLSpringAnimation(keyPath, fromValue, toValue, duration, bounce);
}

static id CurrentLayerValue(CALayer *layer, NSString *keyPath, NSString *animKey) {
  id pres = [layer.presentationLayer valueForKeyPath:keyPath];
  if (pres != nil) {
    return pres;
  }
  // Recover uncommitted animation start value when updating twice before the commit flush
  CAAnimation *existing = animKey != nil ? [layer animationForKey:animKey] : nil;
  if ([existing isKindOfClass:[CABasicAnimation class]]) {
    id pendingFrom = ((CABasicAnimation *)existing).fromValue;
    if (pendingFrom != nil) {
      return pendingFrom;
    }
  }
  return [layer valueForKeyPath:keyPath];
}

void SPLAnimateLayerColor(CALayer *layer, NSString *keyPath, CGColorRef targetColor,
                          NSTimeInterval duration, NSString *animKey) {
  if (layer == nil) {
    return;
  }
  CGColorRef clear = [NSColor clearColor].CGColor;
  CGColorRef toColor = targetColor != NULL ? targetColor : clear;
  id currentVal = CurrentLayerValue(layer, keyPath, animKey);
  id fromObj = currentVal != nil ? currentVal : (__bridge id)clear;
  CGColorRef fromColor = (__bridge CGColorRef)fromObj;
  [layer removeAnimationForKey:animKey];
  if ((fromColor == NULL || !CGColorEqualToColor(fromColor, toColor)) && duration > 0.0) {
    CABasicAnimation *anim = [CABasicAnimation animationWithKeyPath:keyPath];
    anim.fromValue = fromObj;
    anim.toValue = (__bridge id)toColor;
    anim.duration = duration;
    anim.timingFunction = SPLEaseStandard();
    [layer addAnimation:anim forKey:animKey];
  }
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  [layer setValue:(__bridge id)toColor forKeyPath:keyPath];
  [CATransaction commit];
}

void SPLAnimateLayerOpacity(CALayer *layer, float toOpacity, NSTimeInterval duration, BOOL isExit,
                            NSString *animKey) {
  if (layer == nil) {
    return;
  }
  id opVal = CurrentLayerValue(layer, @"opacity", animKey);
  float fromOp = opVal != nil ? [opVal floatValue] : layer.opacity;
  [layer removeAnimationForKey:animKey];
  if (duration > 0.0 && fabsf(fromOp - toOpacity) > 0.005F) {
    CABasicAnimation *anim = [CABasicAnimation animationWithKeyPath:@"opacity"];
    anim.fromValue = @(fromOp);
    anim.toValue = @(toOpacity);
    anim.duration = duration;
    anim.timingFunction = isExit ? SPLEaseExit() : SPLEaseEnter();
    [layer addAnimation:anim forKey:animKey];
  }
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  layer.opacity = toOpacity;
  [CATransaction commit];
}

void SPLAnimateLayerTransform(CALayer *layer, CATransform3D toTransform, NSTimeInterval duration,
                              CGFloat bounce, BOOL isExit, NSString *animKey) {
  if (layer == nil) {
    return;
  }
  id trVal = CurrentLayerValue(layer, @"transform", animKey);
  CATransform3D fromT = trVal != nil ? [trVal CATransform3DValue] : layer.transform;
  [layer removeAnimationForKey:animKey];
  if (duration > 0.0 && !SPLReduceMotion() && !CATransform3DEqualToTransform(fromT, toTransform)) {
    CAAnimation *anim =
        BuildValueAnimation(@"transform", [NSValue valueWithCATransform3D:fromT],
                            [NSValue valueWithCATransform3D:toTransform], duration, bounce, isExit);
    [layer addAnimation:anim forKey:animKey];
  }
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  layer.transform = toTransform;
  [CATransaction commit];
}

void SPLAnimateLayerFrame(CALayer *layer, CGRect toFrame, NSTimeInterval duration, CGFloat bounce,
                          BOOL isExit, NSString *animKeyPrefix) {
  if (layer == nil) {
    return;
  }
  CGPoint ap = layer.anchorPoint;
  CGPoint toPos = CGPointMake(CGRectGetMinX(toFrame) + (ap.x * CGRectGetWidth(toFrame)),
                              CGRectGetMinY(toFrame) + (ap.y * CGRectGetHeight(toFrame)));
  CGRect toBounds = CGRectMake(0.0, 0.0, CGRectGetWidth(toFrame), CGRectGetHeight(toFrame));
  NSString *posKey = [animKeyPrefix stringByAppendingString:@".position"];
  NSString *boundsKey = [animKeyPrefix stringByAppendingString:@".bounds"];
  id posVal = CurrentLayerValue(layer, @"position", posKey);
  id boundsVal = CurrentLayerValue(layer, @"bounds", boundsKey);
  CGPoint fromPos = posVal != nil ? NSPointToCGPoint([posVal pointValue]) : layer.position;
  CGRect fromBounds = boundsVal != nil ? NSRectToCGRect([boundsVal rectValue]) : layer.bounds;
  [layer removeAnimationForKey:posKey];
  [layer removeAnimationForKey:boundsKey];
  if (duration > 0.0 && !SPLReduceMotion()) {
    if (fabs(fromPos.x - toPos.x) > 0.25 || fabs(fromPos.y - toPos.y) > 0.25) {
      CAAnimation *pa = BuildValueAnimation(
          @"position", [NSValue valueWithPoint:NSPointFromCGPoint(fromPos)],
          [NSValue valueWithPoint:NSPointFromCGPoint(toPos)], duration, bounce, isExit);
      [layer addAnimation:pa forKey:posKey];
    }
    if (fabs(CGRectGetWidth(fromBounds) - CGRectGetWidth(toBounds)) > 0.25 ||
        fabs(CGRectGetHeight(fromBounds) - CGRectGetHeight(toBounds)) > 0.25) {
      CAAnimation *ba = BuildValueAnimation(
          @"bounds", [NSValue valueWithRect:NSRectFromCGRect(fromBounds)],
          [NSValue valueWithRect:NSRectFromCGRect(toBounds)], duration, bounce, isExit);
      [layer addAnimation:ba forKey:boundsKey];
    }
  }
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  layer.position = toPos;
  layer.bounds = toBounds;
  [CATransaction commit];
}

id SPLSnapshotLayerContents(NSView *view) {
  if (view == nil) {
    return nil;
  }
  view.wantsLayer = YES;
  [view layoutSubtreeIfNeeded];
  CALayer *layer = view.layer;
  if (layer == nil) {
    return nil;
  }
  CGSize sz = view.bounds.size;
  if (sz.width < 1.0 || sz.height < 1.0) {
    return nil;
  }
  CGFloat backing = view.window.backingScaleFactor;
  CGFloat scale = backing > 0.0 ? backing : 2.0;
  size_t pw = (size_t)ceil(sz.width * scale);
  size_t ph = (size_t)ceil(sz.height * scale);
  CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
  CGContextRef ctx = CGBitmapContextCreate(
      NULL, pw, ph, 8, 0, cs, kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Host);
  CGColorSpaceRelease(cs);
  if (ctx == NULL) {
    return nil;
  }
  if (view.isFlipped != layer.geometryFlipped) {
    CGContextTranslateCTM(ctx, 0.0, (CGFloat)ph);
    CGContextScaleCTM(ctx, scale, -scale);
  } else {
    CGContextScaleCTM(ctx, scale, scale);
  }
  [layer renderInContext:ctx];
  CGImageRef img = CGBitmapContextCreateImage(ctx);
  CGContextRelease(ctx);
  return img != NULL ? CFBridgingRelease(img) : nil;
}

static NSCache<NSString *, NSDictionary *> *SymbolContentsCache(void) {
  static NSCache<NSString *, NSDictionary *> *cache = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    cache = [[NSCache alloc] init];
    cache.countLimit = 256;
  });
  return cache;
}

id SPLTintedSymbolContents(NSString *symbolName, CGFloat pt, NSFontWeight weight, NSColor *color,
                           NSAppearance *appearance, CGFloat scale, NSSize *outSize) {
  if (symbolName.length == 0 || color == nil) {
    return nil;
  }
  CGFloat s = scale > 0.0 ? scale : 2.0;
  NSAppearance *app = appearance != nil ? appearance : NSApp.effectiveAppearance;
  NSAppearanceName appMatch =
      [app bestMatchFromAppearancesWithNames:@[ NSAppearanceNameAqua, NSAppearanceNameDarkAqua ]];
  BOOL dark = [appMatch isEqualToString:NSAppearanceNameDarkAqua];
  __block id result = nil;
  [app performAsCurrentDrawingAppearance:^{
    NSColor *srgb = [color colorUsingColorSpace:[NSColorSpace sRGBColorSpace]];
    NSString *colorKey = srgb != nil
                             ? [NSString stringWithFormat:@"%.3f,%.3f,%.3f,%.3f", srgb.redComponent,
                                                          srgb.greenComponent, srgb.blueComponent,
                                                          srgb.alphaComponent]
                             : color.description;
    NSString *cacheKey = [NSString stringWithFormat:@"%@|%.2f|%.2f|%@|%d|%.2f", symbolName, pt,
                                                    weight, colorKey, dark ? 1 : 0, s];
    NSDictionary *cached = [SymbolContentsCache() objectForKey:cacheKey];
    if (cached != nil) {
      if (outSize != NULL) {
        *outSize = [cached[@"size"] sizeValue];
      }
      result = cached[@"img"];
      return;
    }
    NSImageSymbolConfiguration *sizeCfg =
        [NSImageSymbolConfiguration configurationWithPointSize:pt weight:weight];
    NSImageSymbolConfiguration *colorCfg =
        [NSImageSymbolConfiguration configurationWithPaletteColors:@[ color ]];
    NSImageSymbolConfiguration *cfg = [sizeCfg configurationByApplyingConfiguration:colorCfg];
    NSImage *img = [[NSImage imageWithSystemSymbolName:symbolName
                              accessibilityDescription:nil] imageWithSymbolConfiguration:cfg];
    if (img == nil) {
      return;
    }
    NSSize sz = img.size;
    if (outSize != NULL) {
      *outSize = sz;
    }
    if (sz.width <= 0.0 || sz.height <= 0.0) {
      return;
    }
    size_t pw = (size_t)ceil(sz.width * s);
    size_t ph = (size_t)ceil(sz.height * s);
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    CGContextRef ctx = CGBitmapContextCreate(
        NULL, pw, ph, 8, 0, cs, kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Host);
    CGColorSpaceRelease(cs);
    if (ctx == NULL) {
      return;
    }
    NSGraphicsContext *nsCtx = [NSGraphicsContext graphicsContextWithCGContext:ctx flipped:NO];
    [NSGraphicsContext saveGraphicsState];
    [NSGraphicsContext setCurrentContext:nsCtx];
    CGContextScaleCTM(ctx, s, s);
    [img drawInRect:NSMakeRect(0.0, 0.0, sz.width, sz.height)];
    [NSGraphicsContext restoreGraphicsState];
    CGImageRef cgImg = CGBitmapContextCreateImage(ctx);
    CGContextRelease(ctx);
    if (cgImg != NULL) {
      result = CFBridgingRelease(cgImg);
      [SymbolContentsCache() setObject:@{@"img" : result, @"size" : [NSValue valueWithSize:sz]}
                                forKey:cacheKey];
    }
  }];
  return result;
}

void SPLCrossfadeGlyphLayer(NSView *owner, CALayer *hostLayer, CALayer *glyphLayer, id contents,
                            CGRect targetFrame, BOOL swapAnimated) {
  if (hostLayer == nil || glyphLayer == nil) {
    return;
  }
  BOOL hostFlipped = [hostLayer contentsAreFlipped];
  BOOL canAnimate = swapAnimated && SPLViewEffectivelyVisible(owner) &&
                    glyphLayer.contents != nil && contents != nil;
  float targetOp = contents != nil ? 1.0F : 0.0F;
  if (!canAnimate && glyphLayer.contents == contents &&
      CGRectEqualToRect(glyphLayer.frame, targetFrame) &&
      glyphLayer.geometryFlipped == hostFlipped && glyphLayer.opacity == targetOp &&
      CATransform3DEqualToTransform(glyphLayer.transform, CATransform3DIdentity)) {
    return;
  }
  if (canAnimate) {
    CALayer *outLayer = [CALayer layer];
    outLayer.contents = glyphLayer.contents;
    outLayer.contentsScale = glyphLayer.contentsScale;
    outLayer.contentsGravity = glyphLayer.contentsGravity;
    outLayer.geometryFlipped = hostFlipped;
    outLayer.bounds = glyphLayer.bounds;
    outLayer.position = glyphLayer.position;
    outLayer.zPosition = glyphLayer.zPosition;
    [hostLayer addSublayer:outLayer];
    BOOL reduceMotion = SPLReduceMotion();
    [CATransaction begin];
    [CATransaction setCompletionBlock:^{
      [outLayer removeFromSuperlayer];
    }];
    CABasicAnimation *outOp = [CABasicAnimation animationWithKeyPath:@"opacity"];
    outOp.fromValue = @1.0;
    outOp.toValue = @0.0;
    outOp.duration = kSaplingMotionFastExit;
    outOp.timingFunction = SPLEaseExit();
    outOp.fillMode = kCAFillModeForwards;
    outOp.removedOnCompletion = NO;
    [outLayer addAnimation:outOp forKey:@"glyphOutOp"];
    if (!reduceMotion) {
      CABasicAnimation *outScale = [CABasicAnimation animationWithKeyPath:@"transform"];
      outScale.fromValue = [NSValue valueWithCATransform3D:CATransform3DIdentity];
      outScale.toValue = [NSValue valueWithCATransform3D:CATransform3DMakeScale(0.6, 0.6, 1.0)];
      outScale.duration = kSaplingMotionFastExit;
      outScale.timingFunction = SPLEaseExit();
      outScale.fillMode = kCAFillModeForwards;
      outScale.removedOnCompletion = NO;
      [outLayer addAnimation:outScale forKey:@"glyphOutScale"];
    }
    [CATransaction commit];
  }

  [glyphLayer removeAnimationForKey:@"glyphInOp"];
  [glyphLayer removeAnimationForKey:@"glyphInScale"];
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  glyphLayer.transform = CATransform3DIdentity;
  glyphLayer.geometryFlipped = hostFlipped;
  glyphLayer.contents = contents;
  glyphLayer.frame = targetFrame;
  glyphLayer.opacity = contents != nil ? 1.0F : 0.0F;
  [CATransaction commit];

  if (canAnimate) {
    CABasicAnimation *inOp = [CABasicAnimation animationWithKeyPath:@"opacity"];
    inOp.fromValue = @0.0;
    inOp.toValue = @1.0;
    inOp.duration = kSaplingMotionFast;
    inOp.timingFunction = SPLEaseEnter();
    [glyphLayer addAnimation:inOp forKey:@"glyphInOp"];
    if (!SPLReduceMotion()) {
      CASpringAnimation *inScale = SPLSpringAnimation(
          @"transform", [NSValue valueWithCATransform3D:CATransform3DMakeScale(0.6, 0.6, 1.0)],
          [NSValue valueWithCATransform3D:CATransform3DIdentity], kSaplingMotionFast, 0.0);
      [glyphLayer addAnimation:inScale forKey:@"glyphInScale"];
    }
  }
}
