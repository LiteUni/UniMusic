#import "motion.h"
#import "sapling_internal.h"
#import "theme.h"

#import <objc/runtime.h>

@interface SaplingGlassContainerView : NSView
@property(nonatomic, assign) double cornerRadius;
@property(nonatomic, assign) CGRect lastShadowBounds;
@property(nonatomic, assign) BOOL lastShadowDark;
@property(nonatomic, assign) BOOL hasShadowCache;
@end

@implementation SaplingGlassContainerView
- (BOOL)performKeyEquivalent:(NSEvent *)event {
  if ([super performKeyEquivalent:event]) {
    return YES;
  }
  return SPLHandlePerformKeyEquivalent(self, event);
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
  SPLApplyDropShadow(self.layer, b, self.cornerRadius, self.effectiveAppearance, 10.0, 16.0, 0.34,
                     0.20);
}

- (void)layout {
  [super layout];
  [self updateShadow];
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  [self updateShadow];
}

- (void)viewDidChangeEffectiveAppearance {
  [super viewDidChangeEffectiveAppearance];
  [self updateShadow];
}
@end

int64_t SPLGlassCreate(double cornerRadius, int64_t contentHandle) {
  NSView *content = SPLResolveView(contentHandle);
  if (content == nil) {
    return 0;
  }
  SaplingGlassContainerView *container = [[SaplingGlassContainerView alloc] init];
  container.translatesAutoresizingMaskIntoConstraints = NO;
  container.cornerRadius = cornerRadius;
  container.wantsLayer = YES;
  container.layer.masksToBounds = NO;
  SPLSetViewInteractiveSurface(container, YES);

  NSView *clip = [[NSView alloc] init];
  clip.translatesAutoresizingMaskIntoConstraints = NO;
  clip.wantsLayer = YES;
  clip.layer.masksToBounds = YES;
  clip.layer.cornerCurve = kCACornerCurveContinuous;
  clip.layer.cornerRadius = cornerRadius;

  NSGlassEffectView *glass = [[NSGlassEffectView alloc] init];
  glass.translatesAutoresizingMaskIntoConstraints = NO;
  glass.cornerRadius = cornerRadius;
  glass.style = NSGlassEffectViewStyleRegular;
  content.translatesAutoresizingMaskIntoConstraints = NO;
  glass.contentView = content;
  [NSLayoutConstraint activateConstraints:@[
    [content.topAnchor constraintEqualToAnchor:glass.topAnchor],
    [content.leadingAnchor constraintEqualToAnchor:glass.leadingAnchor],
    [content.trailingAnchor constraintEqualToAnchor:glass.trailingAnchor],
    [content.bottomAnchor constraintEqualToAnchor:glass.bottomAnchor],
  ]];

  [clip addSubview:glass];
  [container addSubview:clip];
  [NSLayoutConstraint activateConstraints:@[
    [glass.topAnchor constraintEqualToAnchor:clip.topAnchor],
    [glass.leadingAnchor constraintEqualToAnchor:clip.leadingAnchor],
    [glass.trailingAnchor constraintEqualToAnchor:clip.trailingAnchor],
    [glass.bottomAnchor constraintEqualToAnchor:clip.bottomAnchor],
    [clip.topAnchor constraintEqualToAnchor:container.topAnchor],
    [clip.leadingAnchor constraintEqualToAnchor:container.leadingAnchor],
    [clip.trailingAnchor constraintEqualToAnchor:container.trailingAnchor],
    [clip.bottomAnchor constraintEqualToAnchor:container.bottomAnchor],
  ]];
  return SPLPutHandle(container);
}

@interface SaplingSurfaceView : NSView
@end

@implementation SaplingSurfaceView
- (BOOL)wantsUpdateLayer {
  return YES;
}

- (BOOL)performKeyEquivalent:(NSEvent *)event {
  if ([super performKeyEquivalent:event]) {
    return YES;
  }
  return SPLHandlePerformKeyEquivalent(self, event);
}

- (void)updateLayer {
  BOOL dark = SPLAppearanceIsDark(self.effectiveAppearance);
  self.layer.backgroundColor = dark ? [NSColor colorWithWhite:1.0 alpha:0.055].CGColor
                                    : [NSColor colorWithWhite:0.0 alpha:0.04].CGColor;
  self.layer.borderColor = dark ? [NSColor colorWithWhite:1.0 alpha:0.10].CGColor
                                : [NSColor colorWithWhite:0.0 alpha:0.08].CGColor;
}

- (void)viewDidChangeEffectiveAppearance {
  [super viewDidChangeEffectiveAppearance];
  [self setNeedsDisplay:YES];
}
@end

int64_t SPLSurfaceCreate(int64_t contentHandle, double cornerRadius) {
  NSView *content = SPLResolveView(contentHandle);
  if (content == nil) {
    return 0;
  }
  SaplingSurfaceView *surface = [[SaplingSurfaceView alloc] init];
  surface.translatesAutoresizingMaskIntoConstraints = NO;
  surface.wantsLayer = YES;
  surface.layer.cornerCurve = kCACornerCurveContinuous;
  surface.layer.cornerRadius = cornerRadius;
  surface.layer.masksToBounds = YES;
  surface.layer.borderWidth = 1.0;
  SPLSetViewInteractiveSurface(surface, YES);

  content.translatesAutoresizingMaskIntoConstraints = NO;
  [surface addSubview:content];
  [NSLayoutConstraint activateConstraints:@[
    [content.topAnchor constraintEqualToAnchor:surface.topAnchor],
    [content.leadingAnchor constraintEqualToAnchor:surface.leadingAnchor],
    [content.trailingAnchor constraintEqualToAnchor:surface.trailingAnchor],
    [content.bottomAnchor constraintEqualToAnchor:surface.bottomAnchor],
  ]];
  return SPLPutHandle(surface);
}
