//
//  SuaraBridge.h
//  Suara
//
//  Joins the stream screen to the Rust half (rust/ios): the link to Suara on the PC, which takes
//  this iPad's microphone and says which monitors the PC has. Main thread, except pushPCM.
//

#import <UIKit/UIKit.h>

NS_ASSUME_NONNULL_BEGIN

@interface SuaraBridge : NSObject

/// Whether the microphone goes on by itself when a stream starts. On unless turned off.
@property (class, nonatomic) BOOL micStartsWithStream;

- (instancetype)initWithOwner:(UIViewController *)owner host:(NSString *)host hostId:(NSString *)hostId;

/// Starts looking for the PC. The first time for a PC, asks for its pairing code.
- (void)start;
- (void)stop;
/// Asks for the code even if the owner said "Not Now" before.
- (void)askForCode;

@property (nonatomic, readonly) BOOL paired;
/// The PC is answering.
@property (nonatomic, readonly) BOOL linked;
/// Called on the main thread when the link or the PC's monitors change.
@property (nonatomic, copy, nullable) void (^changed)(void);

/// 48 kHz mono. Any thread.
- (void)pushPCM:(const int16_t *)pcm count:(NSUInteger)count;

/// The button that switches monitors. Hidden unless the PC has more than one.
@property (nonatomic, readonly) UIButton *monitorButton;

@end

NS_ASSUME_NONNULL_END
