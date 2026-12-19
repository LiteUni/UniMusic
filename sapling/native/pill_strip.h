#ifndef SAPLING_NATIVE_PILL_STRIP_H_
#define SAPLING_NATIVE_PILL_STRIP_H_

#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

@interface SaplingPillStripController : NSObject
@property(nonatomic, weak) NSStackView *stackView;
@property(nonatomic, assign) BOOL enabled;
@property(nonatomic, assign) NSInteger selectedIndex;
@property(nonatomic, assign) NSInteger hoveredIndex;
@property(nonatomic, assign) CGFloat cornerRadius;
@property(nonatomic, strong) CALayer *selectedLayer;
@property(nonatomic, strong) CALayer *hoverLayer;
@property(nonatomic, assign) BOOL pointerInside;
@property(nonatomic, assign) BOOL initialized;
@property(nonatomic, assign) CGRect selectedTargetFrame;
@property(nonatomic, assign) CGRect hoverTargetFrame;
@property(nonatomic, assign) BOOL hasHoverTargetFrame;
@property(nonatomic, assign) float hoverTargetOpacity;
@property(nonatomic, assign) BOOL hasHoverTargetOpacity;
@property(nonatomic, assign) float selectedTargetOpacity;
@property(nonatomic, assign) BOOL hasSelectedTargetOpacity;
@property(nonatomic, weak) NSView *hoveredPillView;
@property(nonatomic, assign) BOOL hasThemeColors;
@property(nonatomic, assign) BOOL lastThemeDark;

- (instancetype)initWithStackView:(NSStackView *)stackView;
- (void)configureSelectedIndex:(NSInteger)selectedIndex cornerRadius:(CGFloat)cornerRadius;
- (void)refreshThemeColors;
- (void)syncLayout;
- (void)updateHoverAtPoint:(NSPoint)pt nearestRow:(NSView *)target nearestIdx:(NSInteger)idx;
- (void)handleMouseExit;
- (void)resetImmediate;
@end

#endif  // SAPLING_NATIVE_PILL_STRIP_H_
