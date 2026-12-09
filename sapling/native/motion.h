#ifndef SAPLING_NATIVE_MOTION_H_
#define SAPLING_NATIVE_MOTION_H_

#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

extern const void *const kSaplingClosingKey;

static const NSTimeInterval kSaplingMotionFast = 0.08;
static const NSTimeInterval kSaplingMotionFastExit = 0.06;
static const NSTimeInterval kSaplingMotionModerate = 0.16;
static const NSTimeInterval kSaplingMotionModerateExit = 0.12;
static const NSTimeInterval kSaplingMotionSlow = 0.24;
static const NSTimeInterval kSaplingMotionSlowExit = 0.16;
static const NSTimeInterval kSaplingMotionPressRelease = 0.18;

static const NSTimeInterval kSaplingPanelIntro = 0.42;
static const NSTimeInterval kSaplingPanelReenter = 0.30;
static const CGFloat kSaplingPanelBounce = 0.14;
static const CGFloat kSaplingPanelOrbBounce = 0.18;

BOOL SPLReduceMotion(void);
BOOL SPLViewEffectivelyVisible(NSView *view);
CGFloat SPLLayerDy(CALayer *layer, CGFloat dyDown);
CGFloat SPLSuperviewDy(NSView *view, CGFloat dyDown);
CATransform3D SPLCenteredTransform(CGRect bounds, CGFloat scale, CGFloat tx, CGFloat ty);
CAMediaTimingFunction *SPLEaseEnter(void);
CAMediaTimingFunction *SPLEaseExit(void);
CAMediaTimingFunction *SPLEaseStandard(void);
CASpringAnimation *SPLSpringAnimation(NSString *keyPath, id fromValue, id toValue,
                                      NSTimeInterval perceptualDuration, CGFloat bounce);
void SPLAnimateLayerColor(CALayer *layer, NSString *keyPath, CGColorRef targetColor,
                          NSTimeInterval duration, NSString *animKey);
void SPLAnimateLayerOpacity(CALayer *layer, float toOpacity, NSTimeInterval duration, BOOL isExit,
                            NSString *animKey);
void SPLAnimateLayerTransform(CALayer *layer, CATransform3D toTransform, NSTimeInterval duration,
                              CGFloat bounce, BOOL isExit, NSString *animKey);
void SPLAnimateLayerFrame(CALayer *layer, CGRect toFrame, NSTimeInterval duration, CGFloat bounce,
                          BOOL isExit, NSString *animKeyPrefix);
id SPLSnapshotLayerContents(NSView *view);
id SPLTintedSymbolContents(NSString *symbolName, CGFloat pt, NSFontWeight weight, NSColor *color,
                           NSAppearance *appearance, CGFloat scale, NSSize *outSize);
void SPLCrossfadeGlyphLayer(NSView *owner, CALayer *hostLayer, CALayer *glyphLayer, id contents,
                            CGRect targetFrame, BOOL swapAnimated);
NSView *SPLPanelCreateHostView(NSRect frame);

#endif  // SAPLING_NATIVE_MOTION_H_
