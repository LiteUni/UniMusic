#import "list_helpers.h"
#import "motion.h"
#import "sapling_internal.h"
#import "theme.h"

#include <math.h>

@class SaplingGlassOrb;

@interface SaplingOrbFaceView : NSView
@property(nonatomic, weak) SaplingGlassOrb *owner;
@property(nonatomic, strong) CALayer *rimFillLayer;
@property(nonatomic, strong) CALayer *glyphLayer;
@property(nonatomic, assign) NSSize lastSyncedSize;
@end

@interface SaplingGlassOrb : SaplingInteractiveControlView
@property(nonatomic, copy) NSString *symbolName;
@property(nonatomic, assign) double sizePt;
@property(nonatomic, assign) BOOL active;
@property(nonatomic, strong) NSGlassEffectView *glassView;
@property(nonatomic, strong) SaplingOrbFaceView *faceView;
@property(nonatomic, assign) CGRect lastShadowBounds;
@property(nonatomic, assign) BOOL lastShadowDark;
@property(nonatomic, assign) BOOL hasShadowCache;
@end

@implementation SaplingOrbFaceView
- (void)ensureLayers {
  self.wantsLayer = YES;
  if (self.rimFillLayer == nil) {
    CALayer *rf = [CALayer layer];
    rf.borderWidth = 0.75;
    rf.backgroundColor = [NSColor clearColor].CGColor;
    rf.borderColor = [NSColor clearColor].CGColor;
    [self.layer addSublayer:rf];
    self.rimFillLayer = rf;
  }
  if (self.glyphLayer == nil) {
    CALayer *gl = [CALayer layer];
    gl.contentsGravity = kCAGravityResizeAspect;
    gl.zPosition = 2.0;
    [self.layer addSublayer:gl];
    self.glyphLayer = gl;
  }
}

- (void)syncAppearanceAnimated:(BOOL)animated isPress:(BOOL)isPress swapSymbol:(BOOL)swapSymbol {
  SaplingGlassOrb *owner = self.owner;
  if (owner == nil) {
    return;
  }
  [self ensureLayers];
  self.lastSyncedSize = self.bounds.size;

  BOOL dark = SPLAppearanceIsDark(self.effectiveAppearance);
  CGColorRef fill = NULL;
  CGColorRef rim = NULL;
  if (owner.active) {
    CGFloat fillA = 0.16;
    if (owner.pressed) {
      fillA = 0.26;
    } else if (owner.hovered) {
      fillA = 0.22;
    }
    fill = [NSColor.controlAccentColor colorWithAlphaComponent:fillA].CGColor;
    rim = [NSColor.controlAccentColor colorWithAlphaComponent:0.45].CGColor;
  } else if (owner.hovered || owner.pressed) {
    fill = dark ? [NSColor colorWithWhite:1.0 alpha:(owner.pressed ? 0.16 : 0.10)].CGColor
                : [NSColor colorWithWhite:0.0 alpha:(owner.pressed ? 0.12 : 0.06)].CGColor;
  }

  BOOL vis = animated && SPLViewEffectivelyVisible(self);
  NSTimeInterval colorDur = 0.0;
  if (vis) {
    colorDur = (owner.hovered || owner.pressed || owner.active) ? kSaplingMotionFast
                                                                : kSaplingMotionFastExit;
  }
  NSRect rimFrame = NSInsetRect(self.bounds, 0.5, 0.5);
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.rimFillLayer.frame = rimFrame;
  self.rimFillLayer.cornerRadius = NSHeight(rimFrame) * 0.5;
  [CATransaction commit];
  SPLAnimateLayerColor(self.rimFillLayer, @"backgroundColor", fill,
                       isPress ? kSaplingMotionFast : colorDur, @"orbFill");
  SPLAnimateLayerColor(self.rimFillLayer, @"borderColor", rim, colorDur, @"orbRim");

  CGFloat pt = owner.sizePt >= 44.0 ? 18.5 : 14.5;
  NSFontWeight wt = owner.active ? NSFontWeightSemibold : NSFontWeightMedium;
  NSColor *glyphColor =
      owner.active ? NSColor.controlAccentColor
                   : [NSColor.labelColor colorWithAlphaComponent:owner.hovered ? 0.94 : 0.68];
  CGFloat backing = self.window.backingScaleFactor;
  CGFloat scale = backing > 0.0 ? backing : 2.0;
  NSSize sz = NSZeroSize;
  id contents = SPLTintedSymbolContents(owner.symbolName, pt, wt, glyphColor,
                                        self.effectiveAppearance, scale, &sz);
  self.glyphLayer.contentsScale = scale;
  CGRect glyphRect =
      CGRectMake(floor((NSWidth(self.bounds) - sz.width) * 0.5),
                 floor((NSHeight(self.bounds) - sz.height) * 0.5), sz.width, sz.height);
  SPLCrossfadeGlyphLayer(self, self.layer, self.glyphLayer, contents, glyphRect, swapSymbol);
}

- (void)layout {
  [super layout];
  if (!NSEqualSizes(self.bounds.size, self.lastSyncedSize)) {
    [self syncAppearanceAnimated:NO isPress:NO swapSymbol:NO];
  }
}
@end

@implementation SaplingGlassOrb
- (NSSize)intrinsicContentSize {
  return NSMakeSize(self.sizePt, self.sizePt);
}

- (void)updateShadow {
  BOOL dark = SPLAppearanceIsDark(self.effectiveAppearance);
  CGRect b = self.bounds;
  if (self.hasShadowCache && self.lastShadowDark == dark &&
      CGRectEqualToRect(b, self.lastShadowBounds)) {
    return;
  }
  self.hasShadowCache = YES;
  self.lastShadowDark = dark;
  self.lastShadowBounds = b;
  SPLApplyDropShadow(self.layer, b, self.sizePt * 0.5, self.effectiveAppearance, 6.0, 11.0, 0.28,
                     0.16);
}

- (void)layout {
  [super layout];
  [self updateShadow];
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  [self updateShadow];
  [self.faceView syncAppearanceAnimated:NO isPress:NO swapSymbol:NO];
}

- (void)viewDidChangeEffectiveAppearance {
  [super viewDidChangeEffectiveAppearance];
  [self updateShadow];
  [self.faceView syncAppearanceAnimated:NO isPress:NO swapSymbol:NO];
}

- (void)animateScale:(CGFloat)targetScale duration:(NSTimeInterval)dur {
  if (self.layer == nil || SPLReduceMotion()) {
    return;
  }
  CGRect b = self.layer.bounds;
  if (CGRectGetWidth(b) <= 0.0 || CGRectGetHeight(b) <= 0.0) {
    return;
  }
  CATransform3D toT = fabs(targetScale - 1.0) < 0.001
                          ? CATransform3DIdentity
                          : SPLCenteredTransform(b, targetScale, 0.0, 0.0);
  CABasicAnimation *anim = [CABasicAnimation animationWithKeyPath:@"transform"];
  CALayer *pres = self.layer.presentationLayer;
  anim.fromValue =
      [NSValue valueWithCATransform3D:(pres != nil ? pres.transform : self.layer.transform)];
  anim.toValue = [NSValue valueWithCATransform3D:toT];
  anim.duration = dur;
  anim.timingFunction = SPLEaseEnter();
  [self.layer addAnimation:anim forKey:@"orbPress"];
  self.layer.transform = toT;
}

- (void)stateDidChangeAnimated:(BOOL)animated isPress:(BOOL)isPress {
  if (isPress) {
    [self animateScale:(self.pressed ? 0.92 : 1.0)
              duration:(self.pressed ? kSaplingMotionFast : kSaplingMotionPressRelease)];
  } else if (!animated && self.layer != nil) {
    [self.layer removeAnimationForKey:@"orbPress"];
    self.layer.transform = CATransform3DIdentity;
  }
  [self.faceView syncAppearanceAnimated:animated isPress:isPress swapSymbol:NO];
}
@end

int64_t SPLGlassOrbCreate(const char *symbol, double sizePt, uint64_t handler) {
  double sz = sizePt > 0.0 ? sizePt : 48.0;
  SaplingGlassOrb *orb = [[SaplingGlassOrb alloc] init];
  orb.translatesAutoresizingMaskIntoConstraints = NO;
  orb.wantsLayer = YES;
  orb.layer.masksToBounds = NO;
  orb.symbolName = SPLStringFromUTF8(symbol);
  orb.sizePt = sz;
  orb.handler = handler;
  SPLSetViewInteractiveSurface(orb, YES);

  NSView *clip = [[NSView alloc] init];
  clip.translatesAutoresizingMaskIntoConstraints = NO;
  clip.wantsLayer = YES;
  clip.layer.masksToBounds = YES;
  clip.layer.cornerCurve = kCACornerCurveContinuous;
  clip.layer.cornerRadius = sz * 0.5;

  NSGlassEffectView *glass = [[NSGlassEffectView alloc] init];
  glass.translatesAutoresizingMaskIntoConstraints = NO;
  glass.cornerRadius = sz * 0.5;
  glass.style = NSGlassEffectViewStyleRegular;

  SaplingOrbFaceView *face = [[SaplingOrbFaceView alloc] init];
  face.translatesAutoresizingMaskIntoConstraints = NO;
  face.owner = orb;
  glass.contentView = face;
  [NSLayoutConstraint activateConstraints:@[
    [face.topAnchor constraintEqualToAnchor:glass.topAnchor],
    [face.leadingAnchor constraintEqualToAnchor:glass.leadingAnchor],
    [face.trailingAnchor constraintEqualToAnchor:glass.trailingAnchor],
    [face.bottomAnchor constraintEqualToAnchor:glass.bottomAnchor],
  ]];

  [clip addSubview:glass];
  [orb addSubview:clip];
  [NSLayoutConstraint activateConstraints:@[
    [glass.topAnchor constraintEqualToAnchor:clip.topAnchor],
    [glass.leadingAnchor constraintEqualToAnchor:clip.leadingAnchor],
    [glass.trailingAnchor constraintEqualToAnchor:clip.trailingAnchor],
    [glass.bottomAnchor constraintEqualToAnchor:clip.bottomAnchor],
    [clip.topAnchor constraintEqualToAnchor:orb.topAnchor],
    [clip.leadingAnchor constraintEqualToAnchor:orb.leadingAnchor],
    [clip.trailingAnchor constraintEqualToAnchor:orb.trailingAnchor],
    [clip.bottomAnchor constraintEqualToAnchor:orb.bottomAnchor],
    [orb.widthAnchor constraintEqualToConstant:sz],
    [orb.heightAnchor constraintEqualToConstant:sz],
  ]];
  [orb setContentHuggingPriority:NSLayoutPriorityRequired
                  forOrientation:NSLayoutConstraintOrientationHorizontal];
  [orb setContentCompressionResistancePriority:NSLayoutPriorityRequired
                                forOrientation:NSLayoutConstraintOrientationHorizontal];
  orb.glassView = glass;
  orb.faceView = face;
  return SPLPutHandle(orb);
}

void SPLGlassOrbSetSymbol(int64_t handle, const char *symbol) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingGlassOrb class]]) {
    return;
  }
  SaplingGlassOrb *orb = (SaplingGlassOrb *)obj;
  NSString *nextSym = SPLStringFromUTF8(symbol);
  if ([orb.symbolName isEqualToString:nextSym]) {
    return;
  }
  BOOL swap = orb.symbolName.length > 0 && nextSym.length > 0;
  orb.symbolName = nextSym;
  [orb.faceView syncAppearanceAnimated:YES isPress:NO swapSymbol:swap];
}

void SPLGlassOrbSetActive(int64_t handle, bool active) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingGlassOrb class]]) {
    return;
  }
  SaplingGlassOrb *orb = (SaplingGlassOrb *)obj;
  BOOL nextActive = active ? YES : NO;
  if (orb.active == nextActive) {
    return;
  }
  orb.active = nextActive;
  orb.glassView.tintColor =
      nextActive ? [NSColor.controlAccentColor colorWithAlphaComponent:0.20] : nil;
  [orb.faceView syncAppearanceAnimated:YES isPress:NO swapSymbol:NO];
}
